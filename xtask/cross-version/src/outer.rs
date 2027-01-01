//! `cargo xver` — CLAUDE.md rule 12's cross-version contract check, scripted.
//!
//! # What this is
//!
//! CLAUDE.md rule 12 requires, for any change touching the daemon, the TUI↔daemon
//! protocol, orchestration or hooks, that you "build the branch, start a daemon
//! from the previous release with an agent under it, run the branch TUI against
//! that older daemon, and confirm the core flows still work end to end".
//!
//! **The requirement is the SCENARIO, not human fingers.** CLAUDE.md rule 12 spells the
//! procedure out in keystrokes because a person was always going to run it, and
//! four of its paragraphs are about ways a person silently gets it wrong. A
//! driver that reproduces the same scenario and asserts the same tells
//! discharges the same obligation, and is checkable afterwards in a way a
//! recollection is not.
//!
//! # The scenario, and why each step is in it
//!
//! 1. Start the **previous release's** daemon in an isolated sandbox, capturing
//!    its identity.
//! 2. Attach the **previous release's** TUI and bring an orchestration up under
//!    it. *Without live agents the branch TUI silently SIGTERMs the old daemon
//!    and lazy-spawns its own — the build-version handshake behaving as designed
//!    — and every later check then passes against a daemon of the branch's own
//!    build.*
//! 3. Close that TUI with `Ctrl+D`, `Ctrl+C`, **Detach**. *`Ctrl+C` in
//!    `PaneInput` mode goes to the pane, not the deck, and kills a role;
//!    `Stop` shuts down the very daemon the test needs kept alive.*
//! 4. Attach the **branch** TUI. The build-version mismatch prompt naming the
//!    live agents is itself the proof the scenario was reached. Decline it.
//! 5. Exercise the flows: **delegate first, status hook last.** *Sending
//!    `agent-event --type running` before the delegate check makes the daemon
//!    classify that pane's agent type as `Pi`, which routes prompt delivery
//!    differently and makes a delivered delegate briefly look undelivered.*
//! 6. Tear down by **verified identity**, never by name.
//!
//! # Two halves
//!
//! This file is the OUTER half: it builds the inputs, creates the sandbox and
//! starts one `bwrap` namespace with this same binary inside it
//! (`--inner-plan`). The daemon, both TUIs and every deck CLI call are started
//! by the INNER half (`inner.rs`), inside that namespace, and each client only
//! after a pre-connect assertion whose host-side part this half answers over
//! `ctl.rs`. This half executes no deck binary: it checks the downloaded old
//! release against the release's published `checksums.txt`, and the inner half
//! runs its `--version`. `isolation.rs` says what the namespace masks and why.
//!
//! **The branch build runs in a second namespace, the build namespace**
//! (`buildns.rs`, issue #1212): the gate's `cargo metadata` and the
//! `cargo build`, each behind a probe that measures the namespace before Cargo
//! starts. **What this half still runs on the host, as the operator**, is the
//! input acquisition (`git`, `gh`), the toolchain lookup (`rustc --print
//! sysroot`), the fetch phase (`cargo fetch --locked`, which runs no build
//! code), `sha256sum`, `tar`, `date` and `bwrap`. `buildgate.rs` refuses,
//! before anything is built, a branch that changes build-time code relative to
//! its merge-base with `main`, unless `--allow-build-changes` — and such a
//! branch then builds into a target dir of its own.
//!
//! `docs/develop/cross-version-harness.md` is the operational page: how to run
//! it, what it isolates, and what it does not cover.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use clap::Parser;

use crate::probe::Probe;
use crate::report::{Evidence, RunVerdict};
use crate::sandbox::{Direction, EndpointMatrix, EndpointMode, EnvSpec, Sandbox};
use crate::{
    buildgate, buildlock, buildns, ctl, inner, isolation, previous, probe, probes, proc, report,
    sandbox, stub,
};

/// The hidden flag the outer half passes to the copy of this binary it starts
/// inside the namespace.
const INNER_FLAG: &str = "--inner-plan";

/// The eight variables that tell git where a repository is. An ambient one
/// outranks the `current_dir` a command is given (issue #834), so every git
/// command this half runs has them removed.
const GIT_LOCATION_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
];

/// The trust-boundary warning `--help` and `-h` print after the options, for
/// whoever never opens the harness doc.
const TRUST_BOUNDARY: &str = "\
TRUST BOUNDARY - read this before running it on code you have not reviewed.
`cargo xver` builds the branch in a bubblewrap build namespace - no network,
your home, /tmp, /var/tmp and /run masked, the build clone read-only, an
allowlisted environment - and runs its daemon/TUI/CLI scenario in a second
private namespace. It is still NOT an untrusted-code sandbox: the binary the
branch builds runs in the runtime namespace, which masks /run/user/<uid> but
not the rest of /run, so it can connect to host pathname sockets there (the
Docker socket and the system D-Bus, where they exist) and elsewhere; both
namespaces can read the rest of / ; and `git`, `gh` and the crate fetch run
on this host. A branch that changes build-time code relative to its
merge-base with `main` is refused unless you pass --allow-build-changes
after reviewing those changes, and then builds into a target dir of its own.
Run unreviewed or external code only in a disposable VM or as a dedicated
user holding no credentials. See docs/develop/cross-version-harness.md.";

/// CLAUDE.md rule 12's cross-version contract check, as a scripted PTY driver.
#[derive(Parser, Debug)]
#[command(
    name = "xtask-cross-version",
    about = "Reproduce and verify CLAUDE.md rule 12's cross-version manual test for a branch",
    after_help = TRUST_BOUNDARY
)]
struct Opts {
    /// The branch under test — the "new" side. Fetched from `origin` into the
    /// standalone build clone and checked out DETACHED, so nothing there can
    /// commit, amend, rebase or push to it.
    #[arg(long)]
    branch: String,

    /// The previous release — the "old" side. Its published Linux binary is
    /// downloaded with `gh release download` and cached.
    ///
    /// When omitted it is resolved, never defaulted: the highest
    /// `vMAJOR.MINOR.PATCH` release of `--repo` that is neither a draft nor a
    /// prerelease, which must also be the one GitHub marks Latest. A run that
    /// cannot resolve it stops and asks for this flag (`previous.rs`), and the
    /// evidence file records which of the two a run used. Required with
    /// `--old-binary`.
    #[arg(long)]
    previous: Option<String>,

    /// `owner/repo` the release asset and the branch come from.
    #[arg(long, default_value = "vfarcic/dot-agent-deck")]
    repo: String,

    /// Use this binary as the old side instead of downloading a release.
    #[arg(long)]
    old_binary: Option<PathBuf>,

    /// The standalone clone the branch is built in — its own `.git`, never a
    /// linked worktree of the operator's repository. Created on first use and
    /// reused across branches. Defaults to `<repo parent>/dot-agent-deck-xver-src`.
    #[arg(long)]
    source_clone: Option<PathBuf>,

    /// `CARGO_TARGET_DIR` for branches whose build-time code is identical to
    /// their merge-base (the mainline trust domain), reused across them so the
    /// cargo cache survives. A branch built with `--allow-build-changes` builds
    /// into `<this>-opted-in-<branch slug>-<digest>` instead. Defaults to
    /// `<repo parent>/dot-agent-deck-xver-target`.
    #[arg(long)]
    target_dir: Option<PathBuf>,

    /// The fetch phase's Cargo home: `cargo fetch --locked` downloads the
    /// branch's crates into it on the host, and its `registry` is bound
    /// read-only into the build namespace, which has no network. The harness's
    /// own — never the operator's Cargo home, and never given a configuration
    /// or credential. Shared safely by concurrent runs (Cargo locks it).
    /// Defaults to `<repo parent>/dot-agent-deck-xver-cargo`.
    #[arg(long)]
    cargo_cache: Option<PathBuf>,

    /// Where per-run sandboxes are created. Defaults to
    /// `<repo parent>/dot-agent-deck-xver-runs`.
    #[arg(long)]
    runs_root: Option<PathBuf>,

    /// Where release binaries are cached. Defaults to
    /// `<repo parent>/dot-agent-deck-xver-releases`.
    #[arg(long)]
    releases_dir: Option<PathBuf>,

    /// Where to write the markdown evidence report, exactly as given. Defaults
    /// to `.dot-agent-deck/xver-evidence/<branch slug>.md` in this checkout
    /// (`<branch slug>-reverse.md` in a reverse run). Refused with
    /// `--direction both`, which writes two files.
    #[arg(long)]
    evidence: Option<PathBuf>,

    /// How the run addresses the daemon.
    ///
    /// `sandbox-sockets` (the default) pins both socket overrides inside the
    /// sandbox. `resolved` sets neither, so both builds resolve their endpoint
    /// the way they would on a real host — into the run's private `/tmp` and
    /// `/run/user/<uid>`. Required when the change under test IS endpoint
    /// resolution, because those overrides short-circuit it.
    #[arg(long, value_enum, default_value_t = ModeArg::SandboxSockets)]
    endpoint_mode: ModeArg,

    /// Unset `XDG_RUNTIME_DIR` for every process of the runtime scenario.
    ///
    /// This is a whole failure mode of its own for a change that moves the
    /// endpoint path in the FALLBACK case only (issue #1121): with
    /// `XDG_RUNTIME_DIR` set, both builds resolve byte-identical endpoints, and
    /// the run exercises the arm the change did not touch. When it is kept, it
    /// is pinned to the host's spelling `/run/user/<uid>`, which inside the
    /// namespace is a sandbox directory.
    #[arg(long)]
    unset_xdg_runtime_dir: bool,

    /// Turn the experimental feature flag ON for the run. Off by default and
    /// always pinned explicitly.
    #[arg(long)]
    experimental: bool,

    /// Build a branch that changes build-time code relative to its merge-base
    /// with `main` of `--repo`.
    ///
    /// Without it such a branch is refused before `cargo build` runs, naming
    /// the changed build-time files. With it, the branch's build scripts, proc
    /// macros and cargo configuration execute in the build namespace, into a
    /// target dir of the branch's own (`<--target-dir>-opted-in-<slug>-<digest>`), and
    /// the binary they produce runs in the runtime namespace. Review those
    /// files first; the evidence file records that you opted in, which files
    /// changed and which target dir built the binary.
    #[arg(long)]
    allow_build_changes: bool,

    /// Skip `cargo build` and use whatever is already at the target dir. For
    /// iterating on the harness itself. The evidence file then says the binary
    /// was not rebuilt, and which commit its own build id names, if any.
    #[arg(long)]
    skip_build: bool,

    /// Keep the sandbox directory after the run. It is kept automatically on
    /// anything but a clean pass.
    #[arg(long)]
    keep_sandbox: bool,

    /// Refuse to start when the runs root or the cargo target dir has less than
    /// this many GiB free (CLAUDE.md rule 14).
    #[arg(long, default_value_t = 100)]
    min_free_gib: u64,

    /// Cap every stand-in agent's lifetime. The namespace's exit is the first
    /// backstop; this is the second.
    #[arg(long, default_value_t = 1800)]
    max_agent_lifetime_secs: u64,

    /// Kill the whole namespace if the inner half has not finished by then.
    #[arg(long, default_value_t = 1200)]
    run_timeout_secs: u64,

    /// How long to wait for another `cargo xver` run to release the build
    /// clone and target dir this run needs (issue #1530). A run holds both
    /// from before its first `git` command in the clone until its branch
    /// binary is staged into its sandbox, so the wait is for one fetch and
    /// build, not for a whole run. `0` refuses at once. Either way the message
    /// names the run holding them.
    #[arg(long, default_value_t = 1200)]
    lock_wait_secs: u64,

    /// Which pairing to run.
    ///
    /// `forward` (the default, and CLAUDE.md rule 12's pairing): the previous release's
    /// daemon with the branch TUI and CLI. `reverse`: the BRANCH daemon with the
    /// previous release's TUI and CLI — the only pairing that executes a
    /// daemon-side change. `both`: forward, then reverse, each in its own
    /// sandbox and namespace, each with its own evidence file.
    #[arg(long, value_enum, default_value_t = DirectionArg::Forward)]
    direction: DirectionArg,

    /// The branch-specific stimulus a reverse run carries after the four tells.
    ///
    /// `auto` (the default) selects it from the issue number in the branch's
    /// `dispatch-issue-<n>` or `dispatch-issue-<n>-<slug>` path component, and
    /// refuses the run when it cannot tie the branch to exactly one probe — a
    /// coupled unit's `dispatch-issue-<a>-<b>` names two issues and is refused
    /// — it never falls back. `generic` asks for no stimulus
    /// on purpose: the four tells plus a `role-set` tell, in any endpoint mode,
    /// which is how the #1179 negative control runs (`--branch main --direction
    /// reverse --probe generic --endpoint-mode resolved
    /// --unset-xdg-runtime-dir`). Probes run in the reverse direction only;
    /// asking for one explicitly with `--direction forward` is refused rather
    /// than silently ignored.
    #[arg(long, value_enum, default_value_t = ProbeArg::Auto)]
    probe: ProbeArg,
}

impl Opts {
    /// Anchor every path option to `cwd`, the directory the command was run
    /// from, before any of them reaches a command with a working directory of
    /// its own (issue #1453).
    ///
    /// A relative path is otherwise resolved by whichever process reads it,
    /// from wherever that process runs: [`create_clone`] runs `git clone` from
    /// the clone's PARENT, so `--source-clone ../x` passed through still
    /// relative landed one directory above where it names. Lexical
    /// (`Path::join`) rather than `canonicalize`, because most of these paths
    /// do not exist yet, and an absolute path is kept exactly as given.
    /// The standalone build clone: `--source-clone`, else
    /// `<repo parent>/dot-agent-deck-xver-src`.
    fn clone_path(&self, repo_parent: &Path) -> PathBuf {
        self.source_clone
            .clone()
            .unwrap_or_else(|| repo_parent.join("dot-agent-deck-xver-src"))
    }

    fn anchored_at(mut self, cwd: &Path) -> Self {
        for path in [
            &mut self.old_binary,
            &mut self.source_clone,
            &mut self.target_dir,
            &mut self.cargo_cache,
            &mut self.runs_root,
            &mut self.releases_dir,
            &mut self.evidence,
        ]
        .into_iter()
        .flatten()
        {
            if path.is_relative() {
                *path = cwd.join(&*path);
            }
        }
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum ModeArg {
    SandboxSockets,
    Resolved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum DirectionArg {
    Forward,
    Reverse,
    Both,
}

impl DirectionArg {
    fn directions(self) -> Vec<Direction> {
        match self {
            DirectionArg::Forward => vec![Direction::Forward],
            DirectionArg::Reverse => vec![Direction::Reverse],
            DirectionArg::Both => vec![Direction::Forward, Direction::Reverse],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum ProbeArg {
    Auto,
    Generic,
    TeardownInventory,
    LateSessionStart,
    LogEscaping,
    DiscoveryFallback,
    PasteEnvelope,
    CrossPaneSessionKey,
    SignalAck,
    GitEnv,
}

/// The probe a run in `direction` carries, and how it was chosen, for the
/// output and the evidence file. Forward runs carry none — they are CLAUDE.md rule 12's
/// pairing, whose tells are the four — and an explicit probe there is refused
/// rather than dropped, so nobody reads a forward evidence file as having
/// measured one. In reverse, `auto` either ties the branch to one probe or
/// refuses ([`Probe::for_branch`]).
fn select_probe(
    arg: ProbeArg,
    branch: &str,
    direction: Direction,
) -> Result<(Probe, String), String> {
    let explicit = match arg {
        ProbeArg::Auto => None,
        ProbeArg::Generic => Some(Probe::Generic),
        ProbeArg::TeardownInventory => Some(Probe::TeardownInventory),
        ProbeArg::LateSessionStart => Some(Probe::LateSessionStart),
        ProbeArg::LogEscaping => Some(Probe::LogEscaping),
        ProbeArg::DiscoveryFallback => Some(Probe::DiscoveryFallback),
        ProbeArg::PasteEnvelope => Some(Probe::PasteEnvelope),
        ProbeArg::CrossPaneSessionKey => Some(Probe::CrossPaneSessionKey),
        ProbeArg::SignalAck => Some(Probe::SignalAck),
        ProbeArg::GitEnv => Some(Probe::GitEnv),
    };
    match (direction, explicit) {
        (Direction::Forward, None | Some(Probe::Generic)) => Ok((
            Probe::Generic,
            "forward — CLAUDE.md rule 12's four tells, no probe".to_string(),
        )),
        (Direction::Forward, Some(p)) => Err(format!(
            "the {} probe runs in the reverse direction only — pass `--direction reverse` (or \
             `both`); a forward run is CLAUDE.md rule 12's pairing and asserts the four tells",
            p.name()
        )),
        (Direction::Reverse, Some(p)) => Ok((p, format!("named with `--probe {}`", p.name()))),
        (Direction::Reverse, None) => {
            let (p, issue) = Probe::for_branch(branch)?;
            Ok((
                p,
                format!(
                    "selected by `--probe auto` from issue #{issue} in the branch's \
                     `dispatch-issue-<n>` component"
                ),
            ))
        }
    }
}

/// An explicit `--evidence` is written exactly where it says, in either
/// direction. Otherwise `.dot-agent-deck/xver-evidence/<slug>.md` for a forward
/// run — the path every earlier run wrote — and `<slug>-reverse.md` for a
/// reverse one, so the two directions of one branch never overwrite each other.
///
/// The explicit path used to get the same `-reverse` suffix, which left a
/// reverse run's evidence somewhere its operator had not named. `--direction
/// both`, the one invocation where a single path cannot name both files, is
/// refused up front by [`check_evidence_arg`] instead.
fn evidence_path(explicit: Option<&Path>, root: &Path, slug: &str, d: Direction) -> PathBuf {
    if let Some(path) = explicit {
        return path.to_path_buf();
    }
    let suffix = match d {
        Direction::Forward => ".md",
        Direction::Reverse => "-reverse.md",
    };
    let name = format!("{}{suffix}", fit_component(slug, NAME_MAX - suffix.len()));
    root.join(".dot-agent-deck")
        .join("xver-evidence")
        .join(name)
}

/// `--evidence` names one file and `--direction both` writes two, so the pair
/// is refused before anything is built rather than resolved by renaming one.
fn check_evidence_arg(explicit: Option<&Path>, direction: DirectionArg) -> Result<(), String> {
    match (explicit, direction) {
        (Some(path), DirectionArg::Both) => Err(format!(
            "`--evidence {}` names one file, and `--direction both` writes two (one per \
             direction) — run each direction with its own `--evidence`, or omit it for the \
             default `<branch slug>.md` and `<branch slug>-reverse.md`",
            path.display()
        )),
        _ => Ok(()),
    }
}

pub fn main() -> ExitCode {
    let mut args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    // Hard-linked into a reverse run's sandbox as `claude`, this binary is the
    // synthetic Claude Code stand-in (`stub.rs`), never the harness.
    if args
        .first()
        .and_then(|a| Path::new(a).file_name())
        .is_some_and(|n| n == "claude")
    {
        return stub::main();
    }
    if args.get(1).is_some_and(|a| a == INNER_FLAG) {
        let Some(plan) = args.get(2) else {
            eprintln!("xver: {INNER_FLAG} needs a path");
            return ExitCode::FAILURE;
        };
        return inner::main(Path::new(plan));
    }
    // Started by bubblewrap inside a build namespace: measure it, then exec
    // the Cargo command that follows (`buildns.rs`).
    if args.get(1).is_some_and(|a| a == buildns::PROBE_FLAG) {
        return buildns::probe_main(&args[2..]);
    }
    // The `xver` alias already ends in `--`, so `cargo xver -- --branch x`
    // arrives here as `-- --branch x`, and clap reads everything after a `--`
    // as positional. That spelling was the documented one before this was
    // tolerated, so accept it rather than break every copy of it.
    if args.get(1).is_some_and(|a| a == "--") {
        args.remove(1);
    }
    let opts = match parse_invocation(args) {
        Ok(opts) => opts,
        Err(e) => {
            eprintln!("xver: {e}");
            return ExitCode::FAILURE;
        }
    };
    match run(&opts) {
        Ok(Outcome::Pass) => ExitCode::SUCCESS,
        Ok(Outcome::DeclaredBreak) => ExitCode::from(DECLARED_BREAK_EXIT),
        Ok(Outcome::NotPass) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("\nxver: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Parse the command line and anchor its path options to this process's
/// working directory — the directory the command was run from (issue #1453).
/// `main` and the regression test both go through here.
fn parse_invocation<I, T>(args: I) -> Result<Opts, String>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let cwd =
        std::env::current_dir().map_err(|e| format!("cannot read the current directory: {e}"))?;
    Ok(Opts::parse_from(args).anchored_at(&cwd))
}

// ---------------------------------------------------------------------------
// Small process helpers
// ---------------------------------------------------------------------------

fn utc_now() -> String {
    Command::new("date")
        .args(["-u", "+%Y-%m-%dT%H:%M:%SZ"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "<unknown>".to_string())
}

pub(crate) fn epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Run a plain command and require success, returning stdout.
fn must_run(cmd: &mut Command, what: &str) -> Result<String, String> {
    let out = cmd.output().map_err(|e| format!("{what}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{what} failed ({}):\n{}{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// A `git` command rooted at `dir`, with every ambient location variable
/// removed and no interactive credential prompt.
fn git(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.current_dir(dir).env("GIT_TERMINAL_PROMPT", "0");
    for v in GIT_LOCATION_VARS {
        c.env_remove(v);
    }
    c.env_remove("GIT_CEILING_DIRECTORIES");
    c
}

// ---------------------------------------------------------------------------
// Build inputs
// ---------------------------------------------------------------------------

fn repo_root() -> Result<PathBuf, String> {
    let out = must_run(
        git(&std::env::current_dir().map_err(|e| format!("cwd: {e}"))?)
            .args(["rev-parse", "--show-toplevel"]),
        "git rev-parse --show-toplevel",
    )?;
    Ok(PathBuf::from(out.trim()))
}

/// The release asset the old side is fetched as.
const RELEASE_ASSET: &str = "dot-agent-deck-linux-amd64";

/// The SHA-256 a release's `checksums.txt` publishes for `asset`.
///
/// The file is `task checksums`' `shasum -a 256` output: one `<hex>  <name>`
/// line per asset (`*<name>` in binary mode). Exactly one line must name the
/// asset, with a 64-digit hex digest; anything else is refused rather than
/// guessed at, because this is what authorises executing the file.
fn published_sha256(checksums: &str, asset: &str) -> Result<String, String> {
    let mut found = Vec::new();
    for line in checksums.lines() {
        let Some((digest, name)) = line.trim_end().split_once(char::is_whitespace) else {
            continue;
        };
        let name = name.trim_start();
        let name = name.strip_prefix('*').unwrap_or(name);
        if name == asset {
            found.push(digest.to_ascii_lowercase());
        }
    }
    match found.as_slice() {
        [one] if one.len() == 64 && one.chars().all(|c| c.is_ascii_hexdigit()) => Ok(one.clone()),
        [one] => Err(format!(
            "the release's `checksums.txt` names `{asset}` with {one:?}, which is not a SHA-256"
        )),
        [] => Err(format!(
            "the release's `checksums.txt` has no entry for `{asset}`"
        )),
        _ => Err(format!(
            "the release's `checksums.txt` names `{asset}` {} times",
            found.len()
        )),
    }
}

/// A file's SHA-256, by `sha256sum` with an empty environment.
fn sha256_of(path: &Path) -> Result<String, String> {
    let sum = must_run(
        Command::new("sha256sum")
            .arg(path)
            .env_clear()
            .env("PATH", "/usr/bin:/bin"),
        "sha256sum",
    )?;
    let sha = sum
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if sha.len() != 64 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!(
            "could not read a SHA-256 for {}: {sum:?}",
            path.display()
        ));
    }
    Ok(sha)
}

/// Fetch (or reuse) the previous release's published Linux binary and require
/// its SHA-256 to be the one the release's own `checksums.txt` publishes.
///
/// Nothing here executes it. Its `--version` is checked by the inner half,
/// inside the namespace, against [`isolation::Plan::old_version`] — the old
/// check ran it here, on the host, before anything had authenticated it.
///
/// `checksums.txt` is downloaded again on every run rather than cached beside
/// the binary, so a cached binary is always compared with what the release
/// publishes now, not with a copy that sits in the same writable directory.
/// What a match establishes is that the file is the asset the release in
/// `--repo` published; it says nothing about whether that repository is one to
/// trust. `--old-binary` has no published checksum at all and is recorded as
/// not checksum-verified.
fn old_binary(
    opts: &Opts,
    previous: &str,
    releases: &Path,
    ev: &mut Evidence,
) -> Result<PathBuf, String> {
    if let Some(explicit) = &opts.old_binary {
        let bin =
            std::fs::canonicalize(explicit).map_err(|e| format!("{}: {e}", explicit.display()))?;
        let sha = sha256_of(&bin)?;
        ev.preflight.push(format!(
            "old binary `{}` is caller-supplied (`--old-binary`): **NOT checksum-verified** — no \
             release publishes a checksum for it; SHA-256 `{sha}`, recorded rather than checked. \
             Its `--version` is recorded inside the namespace and not enforced",
            bin.display()
        ));
        return Ok(bin);
    }
    let dir = releases.join(previous);
    std::fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let bin = dir.join(RELEASE_ASSET);
    let cached = bin.exists();
    if !cached {
        must_run(
            Command::new("gh").args([
                "release",
                "download",
                previous,
                "--repo",
                &opts.repo,
                "-p",
                RELEASE_ASSET,
                "-D",
                &dir.to_string_lossy(),
            ]),
            &format!("gh release download {previous} {RELEASE_ASSET}"),
        )?;
    }
    must_run(
        Command::new("gh").args([
            "release",
            "download",
            previous,
            "--repo",
            &opts.repo,
            "-p",
            "checksums.txt",
            "-D",
            &dir.to_string_lossy(),
            "--clobber",
        ]),
        &format!("gh release download {previous} checksums.txt"),
    )?;
    let checksums_file = dir.join("checksums.txt");
    let checksums = std::fs::read_to_string(&checksums_file)
        .map_err(|e| format!("read {}: {e}", checksums_file.display()))?;
    let published = published_sha256(&checksums, RELEASE_ASSET)
        .map_err(|e| format!("{previous} of {}: {e} — refusing to run it", opts.repo))?;
    let bin = std::fs::canonicalize(&bin).map_err(|e| format!("{}: {e}", bin.display()))?;
    let sha = sha256_of(&bin)?;
    if sha != published {
        return Err(format!(
            "`{}` has SHA-256 `{sha}`, but release {previous} of {} publishes `{published}` for \
             `{RELEASE_ASSET}` in its `checksums.txt` — refusing to run it. {}",
            bin.display(),
            opts.repo,
            if cached {
                "The cached copy is not the published asset; delete it and re-run to download it \
                 again, after finding out what changed it."
            } else {
                "The download is not the published asset."
            }
        ));
    }
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("chmod {}: {e}", bin.display()))?;
    ev.preflight.push(format!(
        "old binary `{}` ({}) matched release {previous}'s published checksum: SHA-256 `{sha}` \
         is the `{RELEASE_ASSET}` entry of that release's `checksums.txt` in `{}`, downloaded \
         for this run. Not executed outside the namespace; its `--version` is checked inside",
        bin.display(),
        if cached {
            "cached from an earlier run"
        } else {
            "downloaded by this run"
        },
        opts.repo
    ));
    Ok(bin)
}

/// The file a build clone this harness created carries in its `.git`. Its
/// absence means the clone predates the build namespace (issue #1212), when an
/// opted-in branch's build ran on the host with write access to the clone —
/// including its hooks and git configuration, which the harness's own `git`
/// commands then honour — so the harness no longer builds in it.
const CLONE_MARKER: &str = "xver-namespaced-build-clone";

/// The file a target dir this harness prepared carries: the trust domain it
/// serves ([`Domain`]). A target dir with no marker predates the build
/// namespace, when an opted-in build could write into the one shared target dir
/// and leave artifacts — build-script binaries included — that later builds
/// reuse.
const DOMAIN_MARKER: &str = ".xver-trust-domain";

/// Which target dir builds the branch, decided by the build-time gate.
///
/// Build code can write only into the target dir it is given, so giving an
/// opted-in branch a target dir of its own is what stops its build from
/// poisoning a later one: nothing it wrote is ever bound into another domain's
/// build, while each domain keeps its warm fingerprints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Domain {
    /// The branch's build-time code is identical to its merge-base with `main`:
    /// the shared `--target-dir`, reused across every such branch.
    Mainline,
    /// The branch changes build-time code and the caller opted in: a target dir
    /// of this branch's own, beside the shared one.
    OptedIn,
}

impl Domain {
    fn of(changes: &[(String, String)]) -> Self {
        if changes.is_empty() {
            Domain::Mainline
        } else {
            Domain::OptedIn
        }
    }

    /// The target dir this domain builds in. An opted-in one is named for the
    /// repository and branch together: a readable slug of the branch, plus a
    /// digest of both, since the slug alone collides (`feature/x` and
    /// `feature-x`) and a branch of another `--repo` is another trust domain.
    ///
    /// The slug is cut short when the whole name would not fit `NAME_MAX`
    /// (issue #1562's maximal dispatch branch does not); the digest after it is
    /// what keeps two such branches apart.
    fn dir(self, base: &Path, repo: &str, branch: &str) -> PathBuf {
        match self {
            Domain::Mainline => base.to_path_buf(),
            Domain::OptedIn => {
                let digest = format!("-{:016x}", fnv1a64(format!("{repo}\0{branch}").as_bytes()));
                let used = base.file_name().map_or(0, |n| n.len()) + "-opted-in-".len();
                let mut slug = branch_slug(branch);
                slug.truncate(NAME_MAX.saturating_sub(used + digest.len()));
                let mut s = base.as_os_str().to_owned();
                s.push(format!("-opted-in-{slug}{digest}"));
                PathBuf::from(s)
            }
        }
    }

    /// What the target dir's marker must say: the domain and the repository,
    /// and for an opted-in dir the branch.
    fn label(self, repo: &str, branch: &str) -> String {
        match self {
            Domain::Mainline => format!("mainline {repo}"),
            Domain::OptedIn => format!("opted-in {repo} {branch}"),
        }
    }
}

/// FNV-1a, 64-bit: a stable, dependency-free digest for naming directories.
/// Not a security boundary — the marker, compared in full, is what refuses a
/// directory that serves another domain.
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Make `dir` ready to serve the domain `label`: adopt it when it is absent or
/// empty, keep it when its marker names `label`, and refuse anything else.
fn prepare_domain_dir(dir: &Path, label: &str) -> Result<(), String> {
    let marker = dir.join(DOMAIN_MARKER);
    match std::fs::read_to_string(&marker) {
        Ok(got) if got.trim_end() == label => return Ok(()),
        Ok(got) => {
            return Err(format!(
                "the target dir {} serves the trust domain `{}`, not `{label}`; a target dir \
                 serves one domain only",
                dir.display(),
                got.trim_end()
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("read {}: {e}", marker.display())),
    }
    match std::fs::read_dir(dir) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                return Err(format!(
                    "the target dir {} carries no `{DOMAIN_MARKER}`: it predates the build \
                     namespace (issue #1212), when an opted-in branch's build ran on the host \
                     and could leave artifacts in it that later builds reuse. Remove it and let \
                     the harness recreate it (its first build is cold), or pass --target-dir at \
                     a path that does not exist",
                    dir.display()
                ));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        }
        Err(e) => return Err(format!("read {}: {e}", dir.display())),
    }
    std::fs::write(&marker, format!("{label}\n"))
        .map_err(|e| format!("write {}: {e}", marker.display()))
}

/// `--runs-root` when it is not given.
fn default_runs_root(repo_parent: &Path) -> PathBuf {
    repo_parent.join("dot-agent-deck-xver-runs")
}

/// How much of the branch a sandbox name keeps, as a label for whoever lists
/// the runs root. See [`sandbox_name`].
const SANDBOX_LABEL_MAX: usize = 16;

/// The per-run sandbox directory's name under the runs root:
/// `<label>-<digest>[-rev]-<epoch>`, at most 40 bytes whatever the branch is
/// called (issue #1562).
///
/// The sandbox's sockets live directly under it (`$S/attach.sock`), and a Unix
/// socket path has 108 bytes including the NUL. The name used to be the whole
/// branch slug, so a dispatched unit's `agent/dispatch-issue-<n>-<slug>`
/// overflowed that under the default runs root, after the build had finished.
/// The label is the branch's last path component with a leading `dispatch-`
/// dropped, cut to [`SANDBOX_LABEL_MAX`] bytes (`issue-1540-share`); the digest
/// is of the whole branch, so two branches the cut makes alike still get
/// different names. [`check_sandbox_socket_paths`] refuses, before the build,
/// a runs root too long for even this.
fn sandbox_name(branch: &str, direction: Direction, epoch: u64) -> String {
    let last = branch.rsplit('/').find(|c| !c.is_empty()).unwrap_or("");
    let last = last.strip_prefix("dispatch-").unwrap_or(last);
    let mut label = branch_slug(last);
    label.truncate(SANDBOX_LABEL_MAX);
    if label.is_empty() {
        label.push_str("branch");
    }
    let digest = fnv1a64(branch.as_bytes()) & 0xffff_ffff;
    let rev = match direction {
        Direction::Forward => "",
        Direction::Reverse => "-rev",
    };
    format!("{label}-{digest:08x}{rev}-{epoch}")
}

/// [`sandbox_name`] at `epoch`, or at the first later second whose name is not
/// already taken under `runs_root`. Two runs of one branch, or of two branches
/// the label and digest make alike, can reach this in the same second, and
/// [`Sandbox::create`] refuses an existing entry — after the build, losing it
/// (Greptile, PR #1570). The name keeps its length, so the preflight's socket
/// check still holds for it. A race between this look and the `mkdir` is still
/// refused by [`Sandbox::create`]; this only stops the common case costing a run.
fn free_sandbox_name(runs_root: &Path, branch: &str, direction: Direction, epoch: u64) -> String {
    (epoch..)
        .map(|e| sandbox_name(branch, direction, e))
        .find(|name| std::fs::symlink_metadata(runs_root.join(name)).is_err())
        .expect("an unbounded range of seconds has a free one")
}

/// Every Unix socket path a run in `<runs_root>/<name>` may bind or probe must
/// fit `sun_path`. Run in the preflight, against the canonical runs root
/// [`Sandbox::create`] will use, so a runs root too long for the sandbox's
/// sockets is refused before anything is downloaded or built (issue #1562).
fn check_sandbox_socket_paths(
    runs_root: &Path,
    name: &str,
    mode: EndpointMode,
    keep_xdg: bool,
    uid: u32,
) -> Result<(), String> {
    let sb = Sandbox::at(runs_root.join(name));
    for m in &EndpointMatrix::candidates(&sb, mode, keep_xdg, uid) {
        sandbox::check_socket_path_lengths(m)?;
    }
    Ok(())
}

/// The longest file name Linux filesystems take, in bytes.
const NAME_MAX: usize = 255;

/// `slug` as it is when it is at most `max` bytes; otherwise its first bytes
/// and a digest of the whole, `max` bytes in all, so two long slugs that share
/// a prefix stay apart. `slug` is ASCII ([`branch_slug`]).
fn fit_component(slug: &str, max: usize) -> String {
    if slug.len() <= max {
        return slug.to_string();
    }
    let digest = format!("-{:016x}", fnv1a64(slug.as_bytes()));
    let keep = max.saturating_sub(digest.len());
    format!("{}{digest}", &slug[..keep])
}

/// The branch name with everything but ASCII alphanumerics replaced by `-`.
fn branch_slug(branch: &str) -> String {
    branch
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// `git clone --no-checkout <url> <clone>`, run from the clone's parent.
///
/// `clone` must be absolute, and [`Opts::anchored_at`] is what makes
/// `--source-clone` so: a relative one would be resolved against the parent this
/// runs from rather than the directory the command was run from, which is issue
/// #1453. Refused here too, so a future caller cannot reopen it silently.
fn create_clone(url: &str, clone: &Path) -> Result<(), String> {
    if !clone.is_absolute() {
        return Err(format!(
            "the build clone path {} is relative; it must be anchored to the invoking \
             directory first (issue #1453)",
            clone.display()
        ));
    }
    let parent = clone
        .parent()
        .ok_or_else(|| format!("{} has no parent", clone.display()))?;
    std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    must_run(
        git(parent).args([
            "clone",
            "--quiet",
            "--no-checkout",
            url,
            &clone.to_string_lossy(),
        ]),
        "git clone (standalone build clone)",
    )?;
    Ok(())
}

/// Point the standalone build clone at `origin/<branch>` and build it.
///
/// A standalone clone rather than a linked worktree of the operator's
/// repository, which is what the first version of this harness used: a linked
/// worktree writes its registration, HEAD, index and reflogs into the source
/// repository's common `.git`, outside anything the run owns, where another
/// session's `git worktree prune` can reach it. This clone has its own `.git`,
/// so building a branch writes nothing into the operator's repository. It stays
/// at a fixed path outside the per-run sandbox so the cargo cache in the
/// target dir survives across branches; the run itself executes a staged copy
/// of the binary from inside `$S`.
///
/// Detached, always: the branches this sweeps are being verified, not changed,
/// and a detached HEAD cannot commit to one by accident.
///
/// Between the checkout and the build sits the build-time gate
/// (`buildgate.rs`): `main` of `--repo` is fetched too, and a branch whose diff
/// from their merge-base touches build-time code is refused here, before
/// `cargo build` runs, unless `--allow-build-changes`. A gate that could not be
/// evaluated refuses too. `scratch` is where the merge-base's tree is extracted
/// for `cargo metadata`, and removed again.
///
/// Every Cargo command that reads the branch's or the merge-base's tree runs in
/// a build namespace (`buildns.rs`): the gate's `cargo metadata` and the
/// `cargo build`. The fetch phase in between runs on the host, from `/`, with
/// the harness's own Cargo home at `cargo_cache`. The gate's answer picks the
/// trust domain, and so the target dir, the build writes into.
fn new_binary(
    opts: &Opts,
    clone: &Path,
    target_base: &Path,
    cargo_cache: &Path,
    scratch: &Path,
    ev: &mut Evidence,
) -> Result<(PathBuf, String), String> {
    let url = format!("https://github.com/{}.git", opts.repo);
    let fresh = std::fs::symlink_metadata(clone).is_err();
    if fresh {
        create_clone(&url, clone)?;
        ev.preflight.push(format!(
            "created the standalone build clone {} from {url}",
            clone.display()
        ));
    }
    let dotgit = clone.join(".git");
    let md = std::fs::symlink_metadata(&dotgit)
        .map_err(|e| format!("{}: {e} — not a git clone", dotgit.display()))?;
    if md.file_type().is_file() {
        return Err(format!(
            "{} is a `.git` FILE, so {} is a linked worktree whose metadata lives in another \
             repository. Refusing: pass --source-clone at a standalone clone, or remove this one \
             and let the harness create one",
            dotgit.display(),
            clone.display()
        ));
    }
    if !md.file_type().is_dir() {
        return Err(format!("{} is not a directory", dotgit.display()));
    }
    let marker = dotgit.join(CLONE_MARKER);
    if fresh {
        std::fs::write(
            &marker,
            "created by `cargo xver`, whose builds run with this clone bound read-only (#1212)\n",
        )
        .map_err(|e| format!("write {}: {e}", marker.display()))?;
    } else if std::fs::symlink_metadata(&marker).is_err() {
        return Err(format!(
            "the build clone {} carries no `.git/{CLONE_MARKER}`: it predates the build namespace \
             (issue #1212), when an opted-in branch's build ran on the host with write access to \
             the clone — its hooks and git configuration among it, which the harness's own `git` \
             commands honour. Remove it and let the harness re-create it, or pass --source-clone \
             at a path that does not exist",
            clone.display()
        ));
    }
    let canon_dotgit = std::fs::canonicalize(&dotgit).map_err(|e| format!("{e}"))?;
    for (flag, what) in [
        ("--absolute-git-dir", "git dir"),
        ("--git-common-dir", "common dir"),
    ] {
        let mut cmd = git(clone);
        cmd.args(["rev-parse", "--path-format=absolute", flag]);
        let got = must_run(&mut cmd, &format!("git rev-parse {flag}"))?;
        let got = std::fs::canonicalize(got.trim()).map_err(|e| format!("{e}"))?;
        if got != canon_dotgit {
            return Err(format!(
                "the build clone's {what} is {}, not its own {} — it is not standalone",
                got.display(),
                canon_dotgit.display()
            ));
        }
    }
    let dirty = |when: &str| -> Result<(), String> {
        let st = must_run(
            git(clone).args(["status", "--porcelain", "--untracked-files=no"]),
            "git status",
        )?;
        if !st.trim().is_empty() {
            return Err(format!(
                "the build clone {} has tracked modifications {when} — something other than this \
                 harness edited it; refusing to build a branch on top of them:\n{st}",
                clone.display()
            ));
        }
        Ok(())
    };
    if !fresh {
        dirty("before checkout")?;
    }
    must_run(
        git(clone).args(["fetch", "--quiet", &url, buildgate::BASE_BRANCH]),
        "git fetch main (the build-time gate's base)",
    )?;
    let base_sha = must_run(
        git(clone).args(["rev-parse", "FETCH_HEAD"]),
        "git rev-parse FETCH_HEAD (main)",
    )?
    .trim()
    .to_string();
    must_run(
        git(clone).args(["fetch", "--quiet", &url, &opts.branch]),
        "git fetch <branch>",
    )?;
    must_run(
        git(clone).args(["checkout", "--quiet", "--detach", "FETCH_HEAD"]),
        "git checkout --detach FETCH_HEAD",
    )?;
    let sha = must_run(git(clone).args(["rev-parse", "HEAD"]), "git rev-parse HEAD")?
        .trim()
        .to_string();
    let fetched = must_run(
        git(clone).args(["rev-parse", "FETCH_HEAD"]),
        "git rev-parse FETCH_HEAD",
    )?
    .trim()
    .to_string();
    if sha != fetched {
        return Err(format!(
            "HEAD {sha} is not FETCH_HEAD {fetched} after checkout"
        ));
    }
    dirty("after checkout")?;
    ev.preflight.push(format!(
        "branch source: standalone clone {} (its own `.git`, not a linked worktree), detached at \
         {sha}",
        clone.display()
    ));
    let clone = std::fs::canonicalize(clone)
        .map_err(|e| format!("canonicalize {}: {e}", clone.display()))?;

    let host = buildns::Host::capture(sandbox::current_uid())?;
    let tc = buildns::resolve_toolchain()?;
    println!("xver: {}", tc.describe());
    ev.build.push(tc.describe());

    println!(
        "xver: build-time gate — comparing `{}` with its merge-base with `origin/{}`",
        opts.branch,
        buildgate::BASE_BRANCH
    );
    let (cmp, changes) = {
        let notes = std::cell::RefCell::new(Vec::new());
        let metadata = |dir: &Path, args: &[String]| -> Result<Vec<u8>, String> {
            let plan = buildns::metadata_plan(&host, &tc, dir, buildns::host_sockets()?)?;
            let mut cmd = vec![tc.cargo.display().to_string()];
            cmd.extend(args.iter().cloned());
            let run = buildns::run(&plan, &host.harness, &cmd)?;
            let mut notes = notes.borrow_mut();
            if notes.is_empty() {
                notes.push(format!(
                    "the build-time gate's `cargo metadata --no-deps` ran in a build namespace, \
                     not on the host — {}",
                    buildns::describe(&plan.shape)
                ));
                notes.extend(
                    run.report
                        .notes
                        .iter()
                        .map(|n| format!("metadata namespace: {n}")),
                );
                notes.push(format!(
                    "metadata namespace: no process outlived its PID namespace {}",
                    run.report.pid_ns
                ));
            }
            Ok(run.stdout)
        };
        let out = buildgate::evaluate(
            &clone, &opts.repo, &base_sha, &sha, scratch, &git, &metadata,
        )?;
        ev.build.extend(notes.into_inner());
        out
    };
    let gate = buildgate::decide(
        &opts.branch,
        &changes,
        &cmp,
        opts.allow_build_changes,
        opts.skip_build,
    )?;
    println!("xver: {gate}");
    ev.build_time = gate.clone();
    ev.preflight.push(gate);

    let domain = Domain::of(&changes);
    let mut target = domain.dir(target_base, &opts.repo, &opts.branch);
    if opts.skip_build {
        // Nothing is built, so no trust domain is prepared or marked: the
        // binary is whatever an earlier build left. The domain's own dir when
        // it holds one, else `--target-dir`, and the evidence says which.
        if !target.join("debug").join("dot-agent-deck").exists() {
            target = target_base.to_path_buf();
        }
    } else {
        prepare_domain_dir(&target, &domain.label(&opts.repo, &opts.branch))?;
    }
    let target = std::fs::canonicalize(&target)
        .map_err(|e| format!("canonicalize {}: {e}", target.display()))?;
    let domain_line = match domain {
        Domain::Mainline => format!(
            "trust domain: **mainline** — the branch's build-time code is identical to its \
             merge-base, so it builds in the shared target dir `{}`, which only such builds are \
             given",
            target.display()
        ),
        Domain::OptedIn => format!(
            "trust domain: **opted-in** — the branch changes build-time code, so it builds in a \
             target dir of its own, `{}`, which is never bound into another branch's build; no \
             other target dir is bound into this one",
            target.display()
        ),
    };
    let domain_line = if opts.skip_build {
        format!(
            "`--skip-build`: nothing was built, so no trust domain was prepared; the binary is \
             taken from `{}` ({})",
            target.display(),
            match domain {
                Domain::Mainline => "the mainline target dir",
                Domain::OptedIn if target.as_path() == target_base => {
                    "`--target-dir`, because this opted-in branch's own target dir holds no binary"
                }
                Domain::OptedIn => "this opted-in branch's own target dir",
            }
        )
    } else {
        domain_line
    };
    println!("xver: {domain_line}");
    ev.build.push(domain_line);

    if !opts.skip_build {
        std::fs::create_dir_all(cargo_cache)
            .map_err(|e| format!("create {}: {e}", cargo_cache.display()))?;
        let cargo_cache = std::fs::canonicalize(cargo_cache)
            .map_err(|e| format!("canonicalize {}: {e}", cargo_cache.display()))?;
        println!(
            "xver: fetch phase — cargo fetch --locked into {}",
            cargo_cache.display()
        );
        ev.build.extend(buildns::fetch(
            &tc,
            &cargo_cache,
            &clone.join("Cargo.toml"),
        )?);
        let plan = buildns::build_plan(
            &host,
            &tc,
            &clone,
            &target,
            &cargo_cache,
            buildns::host_sockets()?,
        )?;
        ev.build.push(format!(
            "the branch build ran in a build namespace, not on the host — {}",
            buildns::describe(&plan.shape)
        ));
        println!("xver: building in the build namespace (no network, clone read-only)");
        let started = Instant::now();
        let run = buildns::run(
            &plan,
            &host.harness,
            &[
                tc.cargo.display().to_string(),
                "build".into(),
                "--locked".into(),
                "--offline".into(),
                "--bin".into(),
                "dot-agent-deck".into(),
            ],
        )?;
        ev.build.extend(
            run.report
                .notes
                .iter()
                .map(|n| format!("build namespace: {n}")),
        );
        ev.build.push(format!(
            "`cargo build --locked --offline --bin dot-agent-deck` succeeded in {:.1}s; no \
             process outlived the build's PID namespace {}",
            started.elapsed().as_secs_f64(),
            run.report.pid_ns
        ));
        ev.build.push(buildns::LINK_POOL_NOTE.to_string());
        let head_now = must_run(
            git(&clone).args(["rev-parse", "HEAD"]),
            "git rev-parse HEAD",
        )?;
        let status_now = must_run(
            git(&clone).args(["status", "--porcelain", "--untracked-files=no"]),
            "git status",
        )?;
        if let Some(moved) = clone_moved(&sha, &head_now, &status_now) {
            return Err(moved);
        }
        ev.build.push(format!(
            "the build clone was still at {sha}, with no tracked modification, after the build"
        ));
    }
    let bin = target.join("debug").join("dot-agent-deck");
    if !bin.exists() {
        return Err(format!("no branch binary at {}", bin.display()));
    }
    if opts.skip_build {
        ev.preflight.push(format!(
            "`--skip-build`: `cargo build` was NOT run, so `{}` is whatever was last built there — \
             not necessarily a build of {sha}",
            bin.display()
        ));
    }
    Ok((bin, sha))
}

/// What `--skip-build` means for the evidence: the binary under test is
/// whatever was already in the target dir, and the checked-out HEAD says
/// nothing about it.
///
/// The one source for which commit it was built from is the binary's own
/// build id, `<version>-g<short-sha>[-dirty]` (`build.rs`), read from its
/// `daemon hello`. That is the binary's claim about itself — the branch's
/// `build.rs` stamped it from `git` when it last ran, unless the build
/// environment injected a `DAD_BUILD_ID` — so the note reports it as that
/// rather than as a measurement, and says so plainly when there is none.
fn skip_build_note(head_sha: &str, new_hello: &str) -> String {
    let provenance = "The build id is the binary's own stamp — what the branch's `build.rs` read \
                      from `git` when it last ran, or an injected `DAD_BUILD_ID` — not an \
                      independent measurement.";
    match built_from(head_sha, new_hello) {
        BuiltFrom::NoHello => format!(
            "The branch binary's `daemon hello` was not recorded, so which commit it was built \
             from is NOT knowable from this run. Do not read this run as a test of the branch \
             HEAD `{head_sha}`."
        ),
        BuiltFrom::NoCommit { build_id } => format!(
            "Its build id `{build_id}` names no commit (no `-g<sha>` component), so which commit \
             it was built from is NOT knowable. Do not read this run as a test of the branch \
             HEAD `{head_sha}`."
        ),
        BuiltFrom::Other { build_id, short } => format!(
            "**STALE:** its build id `{build_id}` names commit `{short}`, NOT the branch HEAD \
             `{head_sha}`. This run tested another build, and its tells say nothing about that \
             HEAD. {provenance}"
        ),
        BuiltFrom::DirtyHead { build_id } => format!(
            "Its build id `{build_id}` names the branch HEAD `{head_sha}` with `-dirty`: it was \
             built from that commit PLUS uncommitted changes in the build clone, which is not \
             the commit under test. {provenance}"
        ),
        BuiltFrom::Head { build_id, short } => format!(
            "Its build id `{build_id}` names commit `{short}`, the branch HEAD `{head_sha}`, so by \
             the binary's own stamp it is a build of the commit under test. {provenance}"
        ),
    }
}

/// Which commit the branch binary says it was built from, against the HEAD
/// the run fetched and checked out.
#[derive(Debug, PartialEq, Eq)]
enum BuiltFrom {
    /// No `daemon hello` was recorded: the scenario stopped before it ran.
    NoHello,
    /// The build id carries no `-g<sha>` component.
    NoCommit { build_id: String },
    /// The build id names the HEAD, clean.
    Head { build_id: String, short: String },
    /// The build id names the HEAD, with `-dirty`.
    DirtyHead { build_id: String },
    /// The build id names another commit.
    Other { build_id: String, short: String },
}

/// Read the commit out of the branch binary's own build id,
/// `<version>-g<short-sha>[-dirty]` (`build.rs`), from its `daemon hello`.
fn built_from(head_sha: &str, new_hello: &str) -> BuiltFrom {
    let build_id = serde_json::from_str::<serde_json::Value>(new_hello.trim())
        .ok()
        .and_then(|v| {
            v.get("build_version")
                .and_then(|b| b.as_str())
                .map(str::to_string)
        });
    let Some(build_id) = build_id else {
        return BuiltFrom::NoHello;
    };
    let (stem, dirty) = match build_id.strip_suffix("-dirty") {
        Some(stem) => (stem, true),
        None => (build_id.as_str(), false),
    };
    let short = stem
        .rsplit_once("-g")
        .map(|(_, sha)| sha)
        .filter(|sha| sha.len() >= 4 && sha.chars().all(|c| c.is_ascii_hexdigit()))
        .map(str::to_string);
    let Some(short) = short else {
        return BuiltFrom::NoCommit { build_id };
    };
    if !head_sha
        .to_ascii_lowercase()
        .starts_with(&short.to_ascii_lowercase())
    {
        return BuiltFrom::Other { build_id, short };
    }
    if dirty {
        return BuiltFrom::DirtyHead { build_id };
    }
    BuiltFrom::Head { build_id, short }
}

/// For a run that built the branch itself (issue #1530): the evidence row
/// naming the commit the binary was actually built from, and — when that is
/// not provably the HEAD the run fetched — why the run cannot pass.
///
/// A missing `daemon hello` is recorded but not a mismatch of its own: the
/// scenario stopped before it ran, and that already keeps the run from passing.
fn built_commit_check(head_sha: &str, new_hello: &str) -> (String, Option<String>) {
    match built_from(head_sha, new_hello) {
        BuiltFrom::NoHello => (
            "not recorded — the branch binary's `daemon hello` never ran in this run".to_string(),
            None,
        ),
        BuiltFrom::Head { build_id, short } => (
            format!(
                "`{short}`, the branch HEAD it fetched, by the binary's own build id `{build_id}`"
            ),
            None,
        ),
        BuiltFrom::Other { build_id, short } => (
            format!(
                "**`{short}` — NOT the branch HEAD `{head_sha}` it fetched** (build id `{build_id}`)"
            ),
            Some(format!(
                "its build id `{build_id}` names commit `{short}`, not the branch HEAD \
                 `{head_sha}` the run fetched and checked out — something else checked out in \
                 the build clone during the build, so the tells measured another commit"
            )),
        ),
        BuiltFrom::DirtyHead { build_id } => (
            format!("**the branch HEAD plus uncommitted changes** (build id `{build_id}`)"),
            Some(format!(
                "its build id `{build_id}` says it was built from the branch HEAD `{head_sha}` \
                 plus uncommitted changes in the build clone, which is not the commit under test"
            )),
        ),
        BuiltFrom::NoCommit { build_id } => (
            format!("**not knowable** — the build id `{build_id}` names no commit"),
            Some(format!(
                "its build id `{build_id}` names no commit, so the run cannot confirm it built \
                 the branch HEAD `{head_sha}` it fetched"
            )),
        ),
    }
}

/// The build clone's HEAD and status after the build, against the commit the
/// run checked out before it (issue #1530). Anything that checked out in the
/// clone while Cargo read it — a run that ignored the build lock, such as one
/// from a harness that predates it — shows here.
fn clone_moved(fetched: &str, head_now: &str, status_now: &str) -> Option<String> {
    if head_now.trim() != fetched {
        return Some(format!(
            "the build clone's HEAD moved during the build: it is now {}, but the run fetched, \
             checked out and built {fetched}. Another process checked out in the clone while \
             Cargo was reading it, so the binary may be a build of either commit or a mix of \
             both. Give each concurrent run its own --source-clone and --target-dir",
            head_now.trim()
        ));
    }
    if !status_now.trim().is_empty() {
        return Some(format!(
            "the build clone has tracked modifications after the build of {fetched} — something \
             other than this harness edited it while Cargo was reading it:\n{status_now}"
        ));
    }
    None
}

// ---------------------------------------------------------------------------
// The run
// ---------------------------------------------------------------------------

fn run(opts: &Opts) -> Result<Outcome, String> {
    check_evidence_arg(opts.evidence.as_deref(), opts.direction)?;
    let directions = opts.direction.directions();
    // Refuse a probe/direction combination before anything is built. With
    // `both`, an explicit probe belongs to the reverse half and the forward half
    // stays CLAUDE.md rule 12's four tells.
    let mut probes = Vec::new();
    for d in &directions {
        let arg = if *d == Direction::Forward && opts.direction == DirectionArg::Both {
            ProbeArg::Auto
        } else {
            opts.probe
        };
        let (probe, how) = select_probe(arg, &opts.branch, *d)?;
        if *d == Direction::Reverse {
            println!("xver: reverse probe `{}` — {how}", probe.name());
            probe.check_config(
                match opts.endpoint_mode {
                    ModeArg::SandboxSockets => EndpointMode::SandboxSockets,
                    ModeArg::Resolved => EndpointMode::Resolved,
                },
                !opts.unset_xdg_runtime_dir,
            )?;
        }
        probes.push((probe, how));
    }
    // Resolved once, before anything is built, so `both` runs its two halves
    // against the same release even if one is published in between.
    let previous = previous::resolve(
        opts.previous.as_deref(),
        opts.old_binary.is_some(),
        &opts.repo,
        utc_now,
    )?;
    println!(
        "xver: previous release `{}` — {}",
        previous.tag,
        previous.describe()
    );
    let mut worst = Outcome::Pass;
    let mut first_err = None;
    for (d, (probe, how)) in directions.into_iter().zip(probes) {
        match run_one(opts, &previous, d, probe, how) {
            Ok(outcome) => worst = worst.max(outcome),
            Err(e) => {
                eprintln!("\nxver ({}): {e}", d.name());
                worst = Outcome::NotPass;
                first_err.get_or_insert(e);
            }
        }
    }
    match first_err {
        Some(e) => Err(e),
        None => Ok(worst),
    }
}

/// One run in one direction: its own preflight, sandbox, namespace, evidence
/// file and postconditions.
fn run_one(
    opts: &Opts,
    previous: &previous::Previous,
    direction: Direction,
    probe: Probe,
    probe_selection: String,
) -> Result<Outcome, String> {
    let root = repo_root()?;
    let parent = root
        .parent()
        .ok_or_else(|| "the repository root has no parent".to_string())?
        .to_path_buf();
    let clone = opts.clone_path(&parent);
    let target_dir = opts
        .target_dir
        .clone()
        .unwrap_or_else(|| parent.join("dot-agent-deck-xver-target"));
    let runs_root = opts
        .runs_root
        .clone()
        .unwrap_or_else(|| default_runs_root(&parent));
    let releases = opts
        .releases_dir
        .clone()
        .unwrap_or_else(|| parent.join("dot-agent-deck-xver-releases"));
    let cargo_cache = opts
        .cargo_cache
        .clone()
        .unwrap_or_else(|| parent.join("dot-agent-deck-xver-cargo"));
    let uid = sandbox::current_uid();
    let (user, _) = sandbox::passwd_entry().ok_or("this uid has no password-database entry")?;
    let mode = match opts.endpoint_mode {
        ModeArg::SandboxSockets => EndpointMode::SandboxSockets,
        ModeArg::Resolved => EndpointMode::Resolved,
    };
    let spec = EnvSpec {
        mode,
        keep_xdg_runtime_dir: !opts.unset_xdg_runtime_dir,
        experimental: opts.experimental,
        max_lifetime_secs: opts.max_agent_lifetime_secs,
        uid,
    };

    let mut ev = Evidence {
        branch: opts.branch.clone(),
        previous: previous.tag.clone(),
        previous_source: previous.describe(),
        direction,
        probe,
        probe_selection,
        started_at: utc_now(),
        mode: match mode {
            EndpointMode::SandboxSockets => {
                "sandbox-sockets (both socket overrides pinned inside the sandbox), inside a private namespace".into()
            }
            EndpointMode::Resolved => {
                "resolved (neither socket override set — both builds resolve their own endpoint, into the namespace's private `/tmp` and `/run/user/<uid>`)"
                    .into()
            }
        },
        namespace: "one private bubblewrap namespace for every deck process of the runtime \
                    scenario (the build ran in a build namespace of its own — see Build — and \
                    input acquisition on the host) — \
                    private mount, PID, network, IPC, UTS and user namespaces; BOTH endpoint \
                    roots masked (`/tmp` and `/run/user/<uid>` are sandbox directories), \
                    `/var/tmp` masked, `/var/lib/docker` an empty tmpfs when the host has one, \
                    the operator's home an empty tmpfs, the rest of `/` \
                    bound read-only; see the Isolation section for what was measured"
            .into(),
        xdg_runtime_dir: if opts.unset_xdg_runtime_dir {
            "UNSET for every process of the runtime scenario".into()
        } else {
            format!(
                "`{}` — the host's spelling, which inside the namespace is the sandbox's `run-user`",
                sandbox::runtime_dir(uid).display()
            )
        },
        ..Default::default()
    };

    println!("xver ({}): preflight", direction.name());
    ev.preflight.push(format!(
        "runs root: {}",
        sandbox::require_disk_backed("runs root", &runs_root, opts.min_free_gib)?
    ));
    // The name is minted again once the build is done, so two runs of one
    // branch queued on the build lock still get a sandbox each; the length it
    // is checked at here is the same.
    check_sandbox_socket_paths(
        &std::fs::canonicalize(&runs_root)
            .map_err(|e| format!("canonicalize runs root {}: {e}", runs_root.display()))?,
        &sandbox_name(&opts.branch, direction, epoch_secs()),
        mode,
        spec.keep_xdg_runtime_dir,
        uid,
    )?;
    ev.preflight.push(format!(
        "cargo target dir: {}",
        sandbox::require_disk_backed("cargo target dir", &target_dir, opts.min_free_gib)?
    ));
    ev.preflight.push(format!(
        "fetch-phase Cargo home: {}",
        sandbox::require_disk_backed("fetch-phase Cargo home", &cargo_cache, opts.min_free_gib)?
    ));
    let smoke = isolation::bwrap_smoke()?;
    let outer_mnt = proc::namespace("self", "mnt").ok_or("cannot read /proc/self/ns/mnt")?;
    let outer_net = proc::namespace("self", "net").ok_or("cannot read /proc/self/ns/net")?;
    let outer_pid = proc::namespace("self", "pid").ok_or("cannot read /proc/self/ns/pid")?;
    let host = isolation::capture_host(uid)?;
    if mode == EndpointMode::Resolved {
        // With the namespace these cannot be reached from inside the run anyway;
        // requiring them absent keeps the before/after comparison unambiguous.
        // The SOCKETS, not the per-uid directory: an empty directory a deck left
        // behind is common and harmless, and the snapshot still requires it
        // unchanged for the length of the run.
        for e in host.iter().filter(|e| {
            sandbox::flat_endpoints(uid).contains(&e.path)
                || sandbox::per_uid_endpoints(uid).contains(&e.path)
        }) {
            if e.file.is_some() {
                return Err(format!(
                    "host {} exists. Something on this host is running in the fallback case; \
                     find out what before starting a resolved-mode run (`ss -xlp` names the \
                     owner). Nothing was started and nothing was touched.",
                    e.path.display()
                ));
            }
        }
    }
    let deck_baseline = isolation::deck_census()?;
    let real_log = std::env::var_os("DOT_AGENT_DECK_LOG")
        .map(PathBuf::from)
        .or_else(|| {
            sandbox::passwd_entry().map(|(_, h)| h.join(".local/state/dot-agent-deck/deck.log"))
        });
    let log_mark = real_log.as_deref().and_then(isolation::mark_log);

    println!("xver ({}): inputs", direction.name());
    let old_src = old_binary(opts, &previous.tag, &releases, &mut ev)?;
    // One run at a time on this clone and target dir (issue #1530), held
    // until the branch binary is staged into the sandbox below.
    let holder = format!(
        "pid {}, branch `{}` ({}), since {}, --source-clone {}, --target-dir {}",
        std::process::id(),
        opts.branch,
        direction.name(),
        utc_now(),
        clone.display(),
        target_dir.display()
    );
    let lock = buildlock::acquire(
        &[
            buildlock::Need {
                what: "build clone",
                flag: "--source-clone",
                dir: &clone,
            },
            buildlock::Need {
                what: "target dir",
                flag: "--target-dir",
                dir: &target_dir,
            },
        ],
        &holder,
        Duration::from_secs(opts.lock_wait_secs),
        buildlock::POLL,
        |m| println!("xver ({}): {m}", direction.name()),
    )?;
    ev.build.push(build_lock_note(&lock));
    let mut build_lock = Some(lock);
    let (new_src, head_sha) =
        new_binary(opts, &clone, &target_dir, &cargo_cache, &runs_root, &mut ev)?;
    ev.head_sha = head_sha;

    let slug = branch_slug(&opts.branch);
    let sb_name = free_sandbox_name(&runs_root, &opts.branch, direction, epoch_secs());
    let sb = Sandbox::create(&runs_root, &sb_name)?;
    let runs_root = std::fs::canonicalize(&runs_root).map_err(|e| format!("{e}"))?;
    ev.sandbox_root = sb.root.clone();

    // From here on the evidence file is written whatever happens.
    let evidence_path = evidence_path(opts.evidence.as_deref(), &root, &slug, direction);
    let mut inner_pid_ns: Option<String> = None;
    let outcome = (|| -> Result<(), String> {
        let fixture = probe::fixture(&sb, probe);
        sandbox::write_project(&sb, &fixture, probe.needs_commit())?;
        let harness_src = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
        // Forward: the branch build is the one on `PATH` (the upgrade: new
        // binary on disk, old daemon in memory). Reverse: the previous release
        // is (the downgrade: old binary on disk, branch daemon in memory), and
        // the branch build is staged beside it.
        let mut staging: Vec<(&Path, PathBuf)> = vec![(old_src.as_path(), sb.old_bin())];
        match direction {
            Direction::Forward => staging.push((new_src.as_path(), sb.new_bin(direction))),
            Direction::Reverse => {
                staging.push((new_src.as_path(), sb.new_bin(direction)));
                staging.push((old_src.as_path(), sb.path_bin()));
            }
        }
        staging.push((harness_src.as_path(), sb.harness_bin()));
        if probe.needs_stub() {
            staging.push((harness_src.as_path(), sb.stub_claude()));
        }
        for (src, dst) in staging {
            ev.preflight.push(sandbox::stage_binary(src, &dst)?);
        }
        if let Some(lock) = build_lock.take() {
            lock.still_held()?;
            drop(lock);
            ev.build.push(
                "released the build lock once the branch binary was staged into the sandbox, \
                 its lock files still the ones it locked; another run may check out in the \
                 clone and build into the target dir from here"
                    .to_string(),
            );
        }
        ev.old_binary = sb.old_bin();
        ev.new_binary = sb.new_bin(direction);
        for note in probes::prepare_outer(&sb, probe)? {
            ev.preflight.push(note);
        }

        let extra_env = probe.extra_env(&sb);
        let env = sandbox::run_env(&sb, spec, &user, &extra_env);
        sandbox::check_env(&env, &sb, spec, &extra_env)?;
        let matrices = EndpointMatrix::candidates(&sb, mode, spec.keep_xdg_runtime_dir, uid);
        for m in &matrices {
            sandbox::check_socket_path_lengths(m)?;
        }
        let masks = isolation::masks_for(&sb, uid)?;
        let masked_home = isolation::home_to_mask();
        let plan = isolation::Plan {
            root: sb.root.clone(),
            uid,
            user: user.clone(),
            mode,
            keep_xdg_runtime_dir: spec.keep_xdg_runtime_dir,
            experimental: opts.experimental,
            max_lifetime_secs: opts.max_agent_lifetime_secs,
            previous: previous.tag.clone(),
            direction,
            probe,
            fixture,
            extra_env,
            env,
            matrices,
            old_version: opts
                .old_binary
                .is_none()
                .then(|| format!("dot-agent-deck {}", previous.tag.trim_start_matches('v'))),
            tmpfs: isolation::host_only_dirs_to_mask(
                &masks
                    .iter()
                    .map(|m| m.target.as_path())
                    .chain(masked_home.as_deref())
                    .collect::<Vec<_>>(),
                &[sb.root.as_path()],
            ),
            masks,
            masked_home,
            outer_mnt_ns: outer_mnt.clone(),
        };
        write_private(
            &sb.plan_file(),
            &serde_json::to_string_pretty(&plan).map_err(|e| format!("{e}"))?,
        )?;

        ev.isolated(format!("namespace: {smoke}"));
        ev.isolated(format!(
            "outer half: mount namespace {outer_mnt}, network namespace {outer_net}, PID namespace {outer_pid}"
        ));
        for line in isolation::describe_host(&host) {
            ev.isolated(format!("baseline, {line}"));
        }
        ev.isolated(format!(
            "baseline: {} deck process(es) on the host, recorded by pid, start time and exe",
            deck_baseline.len()
        ));

        let sup = supervise(opts, &sb, &plan, &host, &outer_mnt, &outer_net, &outer_pid)?;
        inner_pid_ns = sup.inner_pid_ns.clone();
        merge_inner(&mut ev, &sb)?;
        for line in sup.notes {
            ev.isolated(line);
        }
        if let Some(f) = sup.failure {
            ev.isolation_failed(f);
        }
        Ok(())
    })();
    if let Err(e) = &outcome {
        record_outer_abort(&mut ev, e);
    }
    if opts.skip_build {
        let note = skip_build_note(&ev.head_sha, &ev.new_hello);
        println!("xver ({}): --skip-build: {note}", direction.name());
        ev.skip_build = Some(note);
    } else {
        let (row, mismatch) = built_commit_check(&ev.head_sha, &ev.new_hello);
        println!("xver ({}): commit built — {row}", direction.name());
        ev.built_commit = row;
        ev.build_mismatch = mismatch;
    }

    println!("xver ({}): postconditions", direction.name());
    let clean = postconditions(
        &mut ev,
        &sb,
        &host,
        &deck_baseline,
        log_mark.as_ref(),
        inner_pid_ns.as_deref(),
    );

    let verdict = ev.verdict();
    let result = run_outcome(&verdict, outcome.is_ok(), clean);
    let disposal = if result != Outcome::NotPass && !opts.keep_sandbox {
        match remove_sandbox(&sb, &runs_root) {
            Ok(()) => format!(
                "the sandbox `{}` was removed after the clean {}",
                sb.root.display(),
                if result == Outcome::Pass {
                    "pass"
                } else {
                    "declared break"
                }
            ),
            Err(e) => format!("the sandbox `{}` was kept: {e}", sb.root.display()),
        }
    } else {
        format!(
            "the sandbox `{}` was kept (not a clean pass or declared break, or --keep-sandbox)",
            sb.root.display()
        )
    };
    println!("xver ({}): {disposal}", direction.name());
    ev.postconditions.push(disposal);
    ev.write_to(&evidence_path)?;
    println!(
        "xver ({}): evidence written to {}",
        direction.name(),
        evidence_path.display()
    );
    println!("xver ({}): {}", direction.name(), verdict.label());
    Ok(result)
}

/// What the evidence says about the build lock a run took.
fn build_lock_note(lock: &buildlock::BuildLock) -> String {
    format!(
        "held an exclusive lock on the build clone and the target dir ({}) from before the first \
         `git` command in the clone until the branch binary was staged; {}",
        lock.files()
            .iter()
            .map(|p| format!("`{}`", p.display()))
            .collect::<Vec<_>>()
            .join(", "),
        if lock.waited_for.is_empty() {
            "no other run held them".to_string()
        } else {
            format!(
                "waited {:.1}s for another run to release them: {}",
                lock.waited.as_secs_f64(),
                lock.waited_for.join("; then ")
            )
        }
    )
}

/// Record an error the outer half hit before or around the namespace. With no
/// tell measured yet it becomes a failing `aborted` tell, so the run cannot
/// read as INCOMPLETE-for-want-of-tells when it actually broke down.
fn record_outer_abort(ev: &mut Evidence, e: &str) {
    ev.step(format!("RUN ABORTED outside the namespace: {e}"));
    if ev.tells.is_empty() {
        ev.tell(
            "aborted",
            "the run did not complete",
            report::Verdict::Fail,
            e.to_string(),
        );
    }
}

/// How a run ended, ordered from best to worst so `both` reports the worse of
/// its two directions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Outcome {
    /// A PASS, with the outer half complete and every postcondition met.
    Pass,
    /// The same, except that the verdict is a declared contract break
    /// (`breaks.rs`): the intended outcome of a break the two builds declare
    /// differently, recorded rather than failed (issue #1596).
    DeclaredBreak,
    /// Everything else: FAIL, INCOMPLETE, a measured non-discovery, an outer
    /// abort, or a postcondition that did not hold.
    NotPass,
}

/// The exit status of a command whose every direction was a clean pass or a
/// clean declared break, and at least one a declared break. Distinct from 0 so
/// a script cannot take it for a pass, and from 1 so CI can record it instead
/// of failing (`.github/workflows/ci.yml`'s `cross-version` job).
const DECLARED_BREAK_EXIT: u8 = 3;

/// How a run ended: the exit status, and whether the sandbox may be removed.
/// Only a PASS verdict, or a DECLARED BREAK one, qualifies — FAIL, INCOMPLETE
/// and a measured non-discovery are all [`Outcome::NotPass`] — and only when
/// the outer half itself completed and every postcondition held.
fn run_outcome(verdict: &RunVerdict, outer_completed: bool, postconditions_clean: bool) -> Outcome {
    if !(outer_completed && postconditions_clean) {
        return Outcome::NotPass;
    }
    match verdict {
        RunVerdict::Pass => Outcome::Pass,
        RunVerdict::DeclaredBreak(_) => Outcome::DeclaredBreak,
        _ => Outcome::NotPass,
    }
}

/// Write a file only its owner can read.
fn write_private(path: &Path, body: &str) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("create {}: {e}", path.display()))?;
    f.write_all(body.as_bytes())
        .map_err(|e| format!("write {}: {e}", path.display()))
}

/// What the outer half learned while the namespace ran.
struct Supervision {
    inner_pid_ns: Option<String>,
    notes: Vec<String>,
    failure: Option<String>,
}

/// Start the namespace and answer the inner half until it exits.
fn supervise(
    opts: &Opts,
    sb: &Sandbox,
    plan: &isolation::Plan,
    host: &[isolation::HostEndpoint],
    outer_mnt: &str,
    outer_net: &str,
    outer_pid: &str,
) -> Result<Supervision, String> {
    println!("xver: entering the namespace");
    let mut child = Command::new("bwrap")
        .args(isolation::bwrap_args(plan))
        .arg("--")
        .arg(sb.harness_bin())
        .arg(INNER_FLAG)
        .arg(sb.plan_file())
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("start bwrap: {e}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or("no stdout pipe to the namespace")?;
    let mut stdin = child.stdin.take().ok_or("no stdin pipe to the namespace")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines() {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let mut sup = Supervision {
        inner_pid_ns: None,
        notes: Vec::new(),
        failure: None,
    };
    let mut preconnects = 0usize;
    let deadline = Instant::now() + Duration::from_secs(opts.run_timeout_secs);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(Ok(line)) => {
                let Some(req) = line.strip_prefix(ctl::PREFIX) else {
                    println!("{line}");
                    continue;
                };
                let reply = match answer(req, &sup, sb, host, outer_mnt, outer_net, outer_pid) {
                    Ok(Some(ns)) => {
                        sup.notes.push(format!(
                            "the inner half reported mount/PID/network namespaces {ns}; each \
                             differs from the outer half's"
                        ));
                        sup.inner_pid_ns = ns.split_whitespace().nth(1).map(str::to_string);
                        "ok".to_string()
                    }
                    Ok(None) => {
                        preconnects += 1;
                        "ok".to_string()
                    }
                    Err(e) => {
                        if sup.failure.is_none() {
                            sup.failure = Some(format!("outer half: {e}"));
                        }
                        ctl::fail_reply(&e)
                    }
                };
                if writeln!(stdin, "{reply}")
                    .and_then(|_| stdin.flush())
                    .is_err()
                {
                    break;
                }
            }
            Ok(Err(e)) => {
                eprintln!("xver: reading the namespace's output: {e}");
                break;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                // The child handle is not reaped, so this reaches bwrap and no
                // one else; `--die-with-parent` and the PID namespace take every
                // process inside down with it.
                let _ = child.kill();
                sup.failure = Some(format!(
                    "the inner half did not finish within {}s; the namespace was killed as a whole",
                    opts.run_timeout_secs
                ));
                break;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(stdin);
    let status = child.wait().map_err(|e| format!("wait for bwrap: {e}"))?;
    sup.notes.push(format!(
        "outer half: answered {preconnects} pre-connect host check(s), every one of them against \
         the baseline; the namespace exited ({status})"
    ));
    Ok(sup)
}

/// Answer one control request. `Ok(Some(ns))` for the namespace report,
/// `Ok(None)` for a passed pre-connect check.
fn answer(
    req: &str,
    sup: &Supervision,
    sb: &Sandbox,
    host: &[isolation::HostEndpoint],
    outer_mnt: &str,
    outer_net: &str,
    outer_pid: &str,
) -> Result<Option<String>, String> {
    if let Some(rest) = req.strip_prefix("ns ") {
        let parts: Vec<&str> = rest.split_whitespace().collect();
        let [mnt, pid, net] = parts[..] else {
            return Err(format!("malformed namespace report {rest:?}"));
        };
        for (inner, outer, what) in [
            (mnt, outer_mnt, "mount"),
            (pid, outer_pid, "PID"),
            (net, outer_net, "network"),
        ] {
            if inner == outer {
                return Err(format!(
                    "the inner half shares the outer half's {what} namespace ({inner})"
                ));
            }
        }
        return Ok(Some(rest.to_string()));
    }
    if let Some(label) = req.strip_prefix("preconnect ") {
        if sup.inner_pid_ns.is_none() {
            return Err(format!("{label}: the namespace was never reported"));
        }
        isolation::verify_host(host).map_err(|e| format!("{label}: {e}"))?;
        let under =
            isolation::host_listeners_under(&sb.root).map_err(|e| format!("{label}: {e}"))?;
        if !under.is_empty() {
            return Err(format!(
                "{label}: the HOST network namespace has listeners under the sandbox: {under:?}"
            ));
        }
        return Ok(None);
    }
    Err(format!("unknown control request {req:?}"))
}

/// Fold the inner half's evidence into this half's.
fn merge_inner(ev: &mut Evidence, sb: &Sandbox) -> Result<(), String> {
    let raw = std::fs::read_to_string(sb.inner_evidence()).map_err(|e| {
        format!(
            "the inner half left no evidence at {}: {e}",
            sb.inner_evidence().display()
        )
    })?;
    let inner: Evidence =
        serde_json::from_str(&raw).map_err(|e| format!("parse the inner half's evidence: {e}"))?;
    ev.old_hello = inner.old_hello;
    ev.new_hello = inner.new_hello;
    ev.daemon_pid = inner.daemon_pid;
    ev.daemon_endpoint = inner.daemon_endpoint;
    ev.discovery = inner.discovery;
    ev.preflight.extend(inner.preflight);
    ev.steps.extend(inner.steps);
    ev.tells.extend(inner.tells);
    ev.excerpts.extend(inner.excerpts);
    ev.isolation.extend(inner.isolation);
    // Already printed by the inner half; keep the first cause, silently.
    if ev.isolation_failure.is_none() {
        ev.isolation_failure = inner.isolation_failure;
    }
    Ok(())
}

/// The outer half's checks after the namespace has exited. Returns whether the
/// sandbox may be removed.
fn postconditions(
    ev: &mut Evidence,
    sb: &Sandbox,
    host: &[isolation::HostEndpoint],
    deck_baseline: &[isolation::DeckProcess],
    log_mark: Option<&isolation::LogMark>,
    inner_pid_ns: Option<&str>,
) -> bool {
    let checks = PostChecks::gather(sb, host, log_mark, inner_pid_ns);
    judge_postconditions(ev, checks, &sb.root, host, deck_baseline, inner_pid_ns)
}

/// What the operator's real log gained during the run: its byte count, and
/// the lines mentioning the sandbox.
type LogGrowth = Result<(u64, Vec<String>), String>;

/// What each postcondition check returned, gathered before any of them is
/// judged, so the judging — which decides whether the run was clean — is a
/// pure function a unit test can drive. `Err` is a check that could not run.
struct PostChecks {
    /// Processes that still refer to the sandbox.
    leaks: Result<Vec<String>, String>,
    /// The host's endpoint candidates against the baseline.
    host: Result<(), String>,
    /// Host listeners under the sandbox.
    host_listeners: Result<Vec<proc::UnixListener>, String>,
    /// The host's deck processes now.
    decks: Result<Vec<isolation::DeckProcess>, String>,
    /// The operator's real log and what it gained during the run; `None` when
    /// it did not exist at baseline.
    log: Option<(PathBuf, LogGrowth)>,
}

impl PostChecks {
    /// Run every check, in the order they are judged.
    fn gather(
        sb: &Sandbox,
        host: &[isolation::HostEndpoint],
        log_mark: Option<&isolation::LogMark>,
        inner_pid_ns: Option<&str>,
    ) -> Self {
        PostChecks {
            leaks: isolation::processes_touching(&sb.root, inner_pid_ns),
            host: isolation::verify_host(host),
            host_listeners: isolation::host_listeners_under(&sb.root),
            decks: isolation::deck_census(),
            log: log_mark.map(|mark| {
                (
                    mark.path.clone(),
                    isolation::log_mentions_since(mark, &sb.root.display().to_string()),
                )
            }),
        }
    }
}

/// Record every postcondition in the evidence and return whether all of them
/// held. A check that FAILED and a check that COULD NOT RUN are treated alike:
/// each makes the run unclean and is recorded as an isolation failure, which
/// makes the verdict INCOMPLETE — an unmeasured postcondition is not a met one.
fn judge_postconditions(
    ev: &mut Evidence,
    checks: PostChecks,
    sandbox_root: &Path,
    host: &[isolation::HostEndpoint],
    deck_baseline: &[isolation::DeckProcess],
    inner_pid_ns: Option<&str>,
) -> bool {
    let mut clean = true;
    let mut fail = |ev: &mut Evidence, msg: String| {
        clean = false;
        ev.postconditions.push(format!("**FAILED:** {msg}"));
        ev.isolation_failed(msg);
    };
    match checks.leaks {
        Ok(hits) if hits.is_empty() => ev.postconditions.push(format!(
            "no process is left in the run's PID namespace ({}), and none refers to `{}` by cwd, \
             root, exe, open file or the run's marker",
            inner_pid_ns.unwrap_or("never reported"),
            sandbox_root.display()
        )),
        Ok(hits) => fail(
            ev,
            format!(
                "processes still refer to the sandbox after the namespace exited (NOT signalled — \
                 the outer half signals nothing but its own bwrap child): {}",
                hits.join("; ")
            ),
        ),
        Err(e) => fail(ev, format!("the leak census could not run: {e}")),
    }
    match checks.host {
        Ok(()) => {
            for line in isolation::describe_host(host) {
                ev.postconditions
                    .push(format!("unchanged since baseline, {line}"));
            }
        }
        Err(e) => fail(ev, e),
    }
    match checks.host_listeners {
        Ok(v) if v.is_empty() => ev
            .postconditions
            .push("the host's Unix socket table has no listener under the sandbox".to_string()),
        Ok(v) => fail(ev, format!("host listeners under the sandbox: {v:?}")),
        Err(e) => fail(ev, e),
    }
    match checks.decks {
        Ok(now) => {
            let gone: Vec<&isolation::DeckProcess> = deck_baseline
                .iter()
                .filter(|b| {
                    !now.iter()
                        .any(|n| n.pid == b.pid && n.start_time == b.start_time)
                })
                .collect();
            ev.postconditions.push(format!(
                "{} of {} baseline deck process(es) are still the same process (pid and start \
                 time){}",
                deck_baseline.len() - gone.len(),
                deck_baseline.len(),
                if gone.is_empty() {
                    String::new()
                } else {
                    format!(
                        "; exited during the run, from outside it — this harness signals no host \
                         process: {}",
                        gone.iter()
                            .map(|g| format!("pid {} `{}`", g.pid, g.exe.display()))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            ));
        }
        Err(e) => fail(ev, format!("the deck census could not run: {e}")),
    }
    match checks.log {
        Some((path, result)) => match result {
            Ok((n, hits)) if hits.is_empty() => ev.postconditions.push(format!(
                "the operator's real log `{}` gained {n} byte(s) from other writers during the \
                 run; none of them mention the sandbox",
                path.display()
            )),
            Ok((_, hits)) => fail(
                ev,
                format!(
                    "the operator's real log `{}` mentions the sandbox: {hits:?}",
                    path.display()
                ),
            ),
            Err(e) => fail(ev, e),
        },
        None => ev.postconditions.push(
            "the operator's real deck log does not exist, so there was nothing to escape into"
                .to_string(),
        ),
    }
    clean
}

/// Remove a finished sandbox — only the canonical `$S` of this run, only after
/// the leak census found nothing, and only if it is still the private directory
/// this run created directly under the runs root.
fn remove_sandbox(sb: &Sandbox, runs_root: &Path) -> Result<(), String> {
    let canon = std::fs::canonicalize(&sb.root).map_err(|e| format!("{e}"))?;
    if canon != sb.root || canon.parent() != Some(runs_root) {
        return Err(format!(
            "{} is not directly under {}; not removing it",
            canon.display(),
            runs_root.display()
        ));
    }
    sandbox::require_private_dir(&canon)?;
    std::fs::remove_dir_all(&canon).map_err(|e| format!("remove {}: {e}", canon.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_is_the_default_and_carries_no_probe() {
        let opts = Opts::parse_from(["xver", "--branch", "agent/dispatch-issue-1109"]);
        assert_eq!(opts.direction, DirectionArg::Forward);
        assert_eq!(opts.direction.directions(), vec![Direction::Forward]);
        assert_eq!(
            select_probe(opts.probe, &opts.branch, Direction::Forward).map(|(p, _)| p),
            Ok(Probe::Generic),
            "an existing invocation keeps its meaning: CLAUDE.md rule 12's four tells"
        );
    }

    #[test]
    fn previous_has_no_hardcoded_default_and_an_explicit_one_is_kept_verbatim() {
        let opts = Opts::parse_from(["xver", "--branch", "b"]);
        assert_eq!(
            opts.previous, None,
            "an omitted --previous is resolved (previous.rs), never defaulted to a tag"
        );
        let opts = Opts::parse_from(["xver", "--branch", "b", "--previous", "v0.40.2"]);
        assert_eq!(opts.previous.as_deref(), Some("v0.40.2"));
    }

    #[test]
    fn a_reverse_run_selects_its_probe_from_the_branch_and_says_how() {
        assert_eq!(
            select_probe(
                ProbeArg::Auto,
                "agent/dispatch-issue-1109",
                Direction::Reverse
            ),
            Ok((
                Probe::TeardownInventory,
                "selected by `--probe auto` from issue #1109 in the branch's \
                 `dispatch-issue-<n>` component"
                    .to_string()
            ))
        );
        assert_eq!(
            select_probe(
                ProbeArg::Generic,
                "agent/dispatch-issue-1109",
                Direction::Reverse
            ),
            Ok((Probe::Generic, "named with `--probe generic`".to_string())),
            "an explicit `generic` downgrades on purpose, never silently"
        );
    }

    /// Issue #1563: the dispatch verb names a unit `issue-<n>-<slug>` as often
    /// as `issue-<n>`, so `auto` reads the issue out of both — and a coupled
    /// unit's `issue-<a>-<b>` is refused as naming two issues, never resolved
    /// to either one.
    #[test]
    fn auto_reads_the_issue_out_of_a_slugged_dispatch_branch_and_refuses_a_coupled_one() {
        for branch in [
            "agent/dispatch-issue-1109-teardown-disclosure",
            "agent/dispatch-issue-1109-v2",
        ] {
            assert_eq!(
                select_probe(ProbeArg::Auto, branch, Direction::Reverse),
                Ok((
                    Probe::TeardownInventory,
                    "selected by `--probe auto` from issue #1109 in the branch's \
                     `dispatch-issue-<n>` component"
                        .to_string()
                )),
                "{branch}"
            );
        }
        let err = select_probe(
            ProbeArg::Auto,
            "agent/dispatch-issue-1109-1121",
            Direction::Reverse,
        )
        .expect_err("a coupled unit names two issues");
        assert!(
            err.contains("more than one issue") && err.contains("#1109, #1121"),
            "says which issues it could not choose between: {err}"
        );
        assert!(err.contains("--probe generic"), "{err}");
        let err = select_probe(
            ProbeArg::Auto,
            "agent/dispatch-issue-1540-shared-last-command",
            Direction::Reverse,
        )
        .expect_err("no probe was written for #1540");
        assert!(
            err.contains("found issue #1540") && err.contains("no probe"),
            "the slug is read past, and the refusal is about the issue: {err}"
        );
    }

    #[test]
    fn auto_refuses_a_reverse_run_it_cannot_tie_to_one_probe() {
        for branch in [
            "some/other-branch",
            "agent/dispatch-issue-1109-1121",
            "agent/dispatch-issue-1562-1563",
            "agent/dispatch-issue-1",
            "agent/dispatch-issue-1-some-slug",
        ] {
            let err = select_probe(ProbeArg::Auto, branch, Direction::Reverse)
                .expect_err("no silent fallback to generic");
            assert!(err.contains("--probe generic"), "{branch}: {err}");
        }
        assert_eq!(
            select_probe(ProbeArg::Auto, "some/other-branch", Direction::Forward).map(|(p, _)| p),
            Ok(Probe::Generic),
            "forward never consults the branch, so `both`'s forward half is unaffected"
        );
    }

    #[test]
    fn an_explicit_probe_is_refused_in_the_forward_direction_rather_than_dropped() {
        let err = select_probe(ProbeArg::LogEscaping, "x", Direction::Forward)
            .expect_err("a forward run carries no probe");
        assert!(err.contains("reverse direction only"), "{err}");
    }

    /// Issue #1562: the longest branch the dispatch verb can create. Its
    /// worktree is the sibling directory `<repo>-dispatch-<name>`, one path
    /// component, so `<name>` is bounded only by `NAME_MAX` (255 bytes) less
    /// `dot-agent-deck-dispatch-`.
    fn maximal_dispatch_branch() -> String {
        let name_max = 255 - "dot-agent-deck-dispatch-".len();
        let mut name = "issue-1540-shared-last-command".to_string();
        while name.len() < name_max {
            name.push_str("-x");
        }
        name.truncate(name_max);
        format!("agent/dispatch-{name}")
    }

    /// Issue #1562: with the default `--runs-root`, the sandbox's socket paths
    /// fit `sun_path` whatever the branch is called. Three dispatched units each
    /// lost a full build to a long `agent/dispatch-issue-<n>-<slug>` overflowing
    /// it. `/home/vfarcic/code` is the repository parent those runs had.
    #[test]
    fn the_default_runs_root_fits_sun_path_for_any_dispatch_branch_name() {
        let runs_root = default_runs_root(Path::new("/home/vfarcic/code"));
        for branch in [
            "agent/dispatch-issue-1540-shared-last-command".to_string(),
            maximal_dispatch_branch(),
        ] {
            for direction in [Direction::Forward, Direction::Reverse] {
                let name = sandbox_name(&branch, direction, 9_999_999_999);
                for mode in [EndpointMode::SandboxSockets, EndpointMode::Resolved] {
                    for keep_xdg in [true, false] {
                        assert_eq!(
                            check_sandbox_socket_paths(&runs_root, &name, mode, keep_xdg, 1000),
                            Ok(()),
                            "{branch} ({direction:?}, {mode:?}, keep_xdg {keep_xdg})"
                        );
                    }
                }
            }
        }
    }

    /// The control for the test above: the bound is the sandbox NAME's, and a
    /// runs root too long for even that is still refused — by the check the
    /// preflight runs before anything is downloaded or built — naming the
    /// option to pass.
    #[test]
    fn the_sandbox_name_is_bounded_and_a_runs_root_too_long_for_it_is_refused() {
        let long = maximal_dispatch_branch();
        let a = sandbox_name(&long, Direction::Reverse, 9_999_999_999);
        assert!(a.len() <= 40, "{a} is {} bytes", a.len());
        assert!(a.starts_with("issue-1540-share-"), "readable label: {a}");
        assert_ne!(
            a,
            sandbox_name(&format!("{long}y"), Direction::Reverse, 9_999_999_999),
            "branches alike in their first bytes get different sandboxes"
        );
        assert_ne!(
            sandbox_name("main", Direction::Forward, 1),
            sandbox_name("main", Direction::Reverse, 1)
        );
        assert!(sandbox_name("weird/", Direction::Forward, 1).starts_with("weird-"));
        let too_long = PathBuf::from(format!("/{}", "r".repeat(80)));
        let err = check_sandbox_socket_paths(
            &too_long,
            &sandbox_name("main", Direction::Forward, 1),
            EndpointMode::SandboxSockets,
            true,
            1000,
        )
        .expect_err("a runs root this long cannot hold the sandbox's sockets");
        assert!(err.contains("--runs-root"), "{err}");
    }

    /// Greptile on PR #1570: a sandbox name already taken under the runs root
    /// — the same branch and direction in the same second — moves to the next
    /// free second instead of failing [`Sandbox::create`] after the build.
    #[test]
    fn a_taken_sandbox_name_moves_to_the_next_free_second() {
        let root = std::env::temp_dir().join(format!("xver-free-name-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let branch = "agent/dispatch-issue-1540-shared-last-command";
        let first = sandbox_name(branch, Direction::Forward, 100);
        assert_eq!(
            free_sandbox_name(&root, branch, Direction::Forward, 100),
            first
        );
        std::fs::create_dir(root.join(&first)).unwrap();
        std::fs::create_dir(root.join(sandbox_name(branch, Direction::Forward, 101))).unwrap();
        let got = free_sandbox_name(&root, branch, Direction::Forward, 100);
        assert_eq!(got, sandbox_name(branch, Direction::Forward, 102));
        assert_eq!(got.len(), first.len(), "the length the preflight checked");
        assert_eq!(
            free_sandbox_name(&root, branch, Direction::Reverse, 100),
            sandbox_name(branch, Direction::Reverse, 100),
            "the other direction's name is its own"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Issue #1562's other two branch-derived names: the evidence file and an
    /// opted-in target dir are each ONE path component, so a maximal dispatch
    /// branch overflowed `NAME_MAX` with both — the evidence file only once the
    /// whole run was over. A name that fits is left exactly as it was.
    #[test]
    fn branch_derived_file_names_fit_name_max_for_any_dispatch_branch_name() {
        let branch = maximal_dispatch_branch();
        let root = Path::new("/repo");
        for d in [Direction::Forward, Direction::Reverse] {
            let path = evidence_path(None, root, &branch_slug(&branch), d);
            let name = path.file_name().expect("a file name").len();
            assert!(name <= 255, "{d:?}: evidence file name is {name} bytes");
            assert_eq!(
                path.parent(),
                Some(Path::new("/repo/.dot-agent-deck/xver-evidence"))
            );
        }
        assert_ne!(
            evidence_path(None, root, &branch_slug(&branch), Direction::Forward),
            evidence_path(
                None,
                root,
                &branch_slug(&format!("{branch}y")),
                Direction::Forward
            ),
            "two long branches that share a prefix keep separate evidence files"
        );
        let base = Path::new("/home/vfarcic/code/dot-agent-deck-xver-target");
        let dir = Domain::OptedIn.dir(base, "vfarcic/dot-agent-deck", &branch);
        let name = dir.file_name().expect("a dir name").len();
        assert!(name <= 255, "opted-in target dir name is {name} bytes");
        assert_eq!(dir.parent(), base.parent());
        assert_eq!(
            Domain::OptedIn.dir(base, "o/r", "feature/x"),
            PathBuf::from(format!(
                "/home/vfarcic/code/dot-agent-deck-xver-target-opted-in-feature-x-{:016x}",
                fnv1a64(b"o/r\0feature/x")
            )),
            "a short branch's target dir is named exactly as before"
        );
    }

    #[test]
    fn both_runs_forward_then_reverse() {
        assert_eq!(
            DirectionArg::Both.directions(),
            vec![Direction::Forward, Direction::Reverse]
        );
    }

    #[test]
    fn a_reverse_run_never_overwrites_the_forward_evidence_file() {
        let root = Path::new("/repo");
        let fwd = evidence_path(None, root, "agent-x", Direction::Forward);
        let rev = evidence_path(None, root, "agent-x", Direction::Reverse);
        assert_eq!(
            fwd,
            Path::new("/repo/.dot-agent-deck/xver-evidence/agent-x.md")
        );
        assert_eq!(
            rev,
            Path::new("/repo/.dot-agent-deck/xver-evidence/agent-x-reverse.md")
        );
    }

    #[test]
    fn an_explicit_evidence_path_is_written_verbatim_in_either_direction() {
        let root = Path::new("/repo");
        for d in [Direction::Forward, Direction::Reverse] {
            for given in [
                "/out/e.md",
                "/out/control-main-1121-generic-reverse.md",
                "/out/e",
            ] {
                assert_eq!(
                    evidence_path(Some(Path::new(given)), root, "agent-x", d),
                    Path::new(given),
                    "{d:?}"
                );
            }
        }
    }

    const CHECKSUMS: &str = "\
6e0d67bea338fac639a66ce4c1cf2e31ef458c55bfc568d51a76a6aa3aaa307f  dot-agent-deck-darwin-amd64
86ea39485067afc2b58bf0c53bb19fdae9ccf43288bac8c6cc3ef5707c6def87  dot-agent-deck-linux-amd64
5ad0d21594739a56f7040dd55ddad30a994f7a0f7c29df6754608bc6656c5829  dot-agent-deck-linux-arm64
";

    #[test]
    fn the_published_checksum_is_the_one_line_naming_the_asset_exactly() {
        assert_eq!(
            published_sha256(CHECKSUMS, RELEASE_ASSET).as_deref(),
            Ok("86ea39485067afc2b58bf0c53bb19fdae9ccf43288bac8c6cc3ef5707c6def87"),
            "not the arm64 line beside it"
        );
        let binary_mode = "86EA39485067AFC2B58BF0C53BB19FDAE9CCF43288BAC8C6CC3EF5707C6DEF87 *dot-agent-deck-linux-amd64\n";
        assert_eq!(
            published_sha256(binary_mode, RELEASE_ASSET).as_deref(),
            Ok("86ea39485067afc2b58bf0c53bb19fdae9ccf43288bac8c6cc3ef5707c6def87"),
            "`shasum -b`'s `*name` and an upper-case digest"
        );
    }

    #[test]
    fn a_missing_duplicated_or_malformed_checksum_entry_is_refused() {
        let missing = "6e0d67bea338fac639a66ce4c1cf2e31ef458c55bfc568d51a76a6aa3aaa307f  dot-agent-deck-linux-amd64.sig\n";
        let err = published_sha256(missing, RELEASE_ASSET).expect_err("no exact entry");
        assert!(err.contains("no entry"), "{err}");
        let twice = format!("{CHECKSUMS}{CHECKSUMS}");
        let err = published_sha256(&twice, RELEASE_ASSET).expect_err("ambiguous");
        assert!(err.contains("2 times"), "{err}");
        let short = "86ea3948  dot-agent-deck-linux-amd64\n";
        let err = published_sha256(short, RELEASE_ASSET).expect_err("not a digest");
        assert!(err.contains("not a SHA-256"), "{err}");
        assert!(published_sha256("", RELEASE_ASSET).is_err());
    }

    #[test]
    fn build_changes_are_refused_by_default_and_the_help_carries_the_trust_boundary() {
        let opts = Opts::parse_from(["xver", "--branch", "b"]);
        assert!(!opts.allow_build_changes, "the opt-in is off unless given");
        let opts = Opts::parse_from(["xver", "--branch", "b", "--allow-build-changes"]);
        assert!(opts.allow_build_changes);
        use clap::CommandFactory;
        let help = Opts::command().render_help().to_string();
        for needle in [
            "TRUST BOUNDARY",
            "NOT an untrusted-code sandbox",
            "--allow-build-changes",
            "disposable VM",
        ] {
            assert!(
                help.contains(needle),
                "{needle:?} missing from --help:\n{help}"
            );
        }
    }

    #[test]
    fn an_explicit_evidence_path_is_refused_only_with_both_directions() {
        let given = Some(Path::new("/out/e.md"));
        assert!(check_evidence_arg(given, DirectionArg::Forward).is_ok());
        assert!(check_evidence_arg(given, DirectionArg::Reverse).is_ok());
        let refused = check_evidence_arg(given, DirectionArg::Both).expect_err("both");
        assert!(
            refused.contains("`--evidence /out/e.md` names one file"),
            "{refused}"
        );
        // The defaults already give each direction its own file.
        assert!(check_evidence_arg(None, DirectionArg::Both).is_ok());
    }
}

/// The outer half's verdict glue: `run_outcome`, `record_outer_abort` and the
/// postcondition judging decide the exit status and whether the run was clean,
/// so they are covered here rather than trusted.
#[cfg(test)]
mod verdict_tests {
    use super::*;
    use report::Verdict;

    fn with_tells(verdicts: &[Verdict]) -> Evidence {
        let mut ev = Evidence::default();
        for (i, v) in verdicts.iter().enumerate() {
            ev.tell(&format!("tell-{}", i + 1), "t", *v, "measured");
        }
        ev
    }

    fn all_held() -> PostChecks {
        PostChecks {
            leaks: Ok(Vec::new()),
            host: Ok(()),
            host_listeners: Ok(Vec::new()),
            decks: Ok(Vec::new()),
            log: None,
        }
    }

    fn judge(ev: &mut Evidence, checks: PostChecks, baseline: &[isolation::DeckProcess]) -> bool {
        judge_postconditions(
            ev,
            checks,
            Path::new("/runs/agent-x-1"),
            &[],
            baseline,
            Some("pid:[4026532000]"),
        )
    }

    #[test]
    fn only_a_pass_with_the_outer_half_complete_and_every_postcondition_met_is_clean() {
        let v = with_tells(&[Verdict::Pass; 4]).verdict();
        assert_eq!(v, RunVerdict::Pass);
        assert_eq!(run_outcome(&v, true, true), Outcome::Pass);
        assert_eq!(
            run_outcome(&v, false, true),
            Outcome::NotPass,
            "the outer half aborted"
        );
        assert_eq!(
            run_outcome(&v, true, false),
            Outcome::NotPass,
            "a postcondition did not hold"
        );
    }

    /// Issue #1530: four passing tells measured on a binary that is not a
    /// build of the fetched HEAD are not a pass for that HEAD.
    #[test]
    fn a_binary_built_from_another_commit_voids_even_four_passing_tells() {
        let head = "e2bbb2050f00ba5eba11c0ffee00000000000000";
        let hello = r#"{"ok":true,"server_version":10,"build_version":"0.41.0-g3715d563"}"#;
        let mut ev = with_tells(&[Verdict::Pass; 4]);
        let (row, mismatch) = built_commit_check(head, hello);
        ev.built_commit = row;
        ev.build_mismatch = mismatch;
        let v = ev.verdict();
        assert!(
            matches!(v, RunVerdict::Incomplete(ref why) if why.contains("3715d563") && why.contains(head)),
            "{v:?}"
        );
        assert_eq!(run_outcome(&v, true, true), Outcome::NotPass);
        let md = ev.render();
        assert!(
            md.contains("| commit built | **`3715d563` — NOT the branch HEAD"),
            "{md}"
        );
    }

    #[test]
    fn an_isolation_failure_dominates_even_a_failing_tell_and_is_incomplete() {
        let mut ev = with_tells(&[Verdict::Pass, Verdict::Fail]);
        ev.isolation_failed("host endpoint changed");
        let v = ev.verdict();
        assert!(
            matches!(v, RunVerdict::Incomplete(ref why) if why.contains("host endpoint changed")),
            "{v:?}"
        );
        assert_eq!(run_outcome(&v, true, true), Outcome::NotPass);
    }

    #[test]
    fn any_failing_tell_is_a_fail_even_beside_an_unmeasured_one() {
        let v = with_tells(&[Verdict::Pass, Verdict::NotChecked, Verdict::Fail]).verdict();
        assert_eq!(v, RunVerdict::Fail);
        assert_eq!(run_outcome(&v, true, true), Outcome::NotPass);
    }

    #[test]
    fn an_unmeasured_tell_is_incomplete_and_never_a_clean_pass() {
        let v = with_tells(&[
            Verdict::Pass,
            Verdict::Pass,
            Verdict::NotChecked,
            Verdict::Pass,
        ])
        .verdict();
        assert!(matches!(v, RunVerdict::Incomplete(_)), "{v:?}");
        assert_eq!(run_outcome(&v, true, true), Outcome::NotPass);
    }

    #[test]
    fn a_measured_non_discovery_exits_non_zero() {
        let mut ev = Evidence {
            direction: Direction::Reverse,
            ..Default::default()
        };
        for id in report::COLLATERAL_TELLS {
            ev.tell(id, "t", Verdict::Pass, "measured");
        }
        ev.discovery = Some("the old TUI lazy-spawned its own daemon".into());
        let v = ev.verdict();
        assert!(matches!(v, RunVerdict::OldClientCannotDiscover(_)), "{v:?}");
        assert_eq!(run_outcome(&v, true, true), Outcome::NotPass);
    }

    #[test]
    fn an_outer_abort_before_any_tell_is_a_fail_not_an_incomplete() {
        let mut ev = Evidence::default();
        record_outer_abort(&mut ev, "start bwrap: No such file or directory");
        assert_eq!(ev.verdict(), RunVerdict::Fail);
        assert_eq!(ev.tells.len(), 1);
        assert_eq!(ev.tells[0].id, "aborted");
        assert_eq!(run_outcome(&ev.verdict(), false, true), Outcome::NotPass);
    }

    #[test]
    fn an_outer_abort_after_passing_tells_adds_none_but_still_is_not_clean() {
        let mut ev = with_tells(&[Verdict::Pass; 4]);
        record_outer_abort(&mut ev, "the inner half left no evidence");
        assert_eq!(
            ev.tells.len(),
            4,
            "no tell is invented on top of measured ones"
        );
        let v = ev.verdict();
        assert_eq!(v, RunVerdict::Pass);
        assert_eq!(
            run_outcome(&v, false, true),
            Outcome::NotPass,
            "the abort alone keeps it from being a clean pass"
        );
    }

    /// Issue #1596: a declared break is its own outcome, with its own exit
    /// status — clean only under the same conditions a pass is, and the worse
    /// of the two when `both` reports one direction of each.
    #[test]
    fn a_declared_break_is_its_own_outcome_and_only_when_clean() {
        let v = RunVerdict::DeclaredBreak("tell-4 (status half)".into());
        assert_eq!(run_outcome(&v, true, true), Outcome::DeclaredBreak);
        assert_eq!(run_outcome(&v, false, true), Outcome::NotPass);
        assert_eq!(run_outcome(&v, true, false), Outcome::NotPass);
        assert_eq!(
            Outcome::Pass.max(Outcome::DeclaredBreak),
            Outcome::DeclaredBreak
        );
        assert_eq!(
            Outcome::DeclaredBreak.max(Outcome::NotPass),
            Outcome::NotPass
        );
        assert_eq!(
            DECLARED_BREAK_EXIT, 3,
            "0 is a pass, 1 a failure, and ci.yml reads 3"
        );
    }

    #[test]
    fn every_postcondition_held_is_clean_and_leaves_the_verdict_alone() {
        let mut ev = with_tells(&[Verdict::Pass; 4]);
        assert!(judge(&mut ev, all_held(), &[]));
        assert!(ev.isolation_failure.is_none());
        assert_eq!(ev.verdict(), RunVerdict::Pass);
        assert!(
            !ev.postconditions.iter().any(|p| p.contains("FAILED")),
            "{:?}",
            ev.postconditions
        );
        assert!(
            ev.postconditions
                .iter()
                .any(|p| p.contains("does not exist, so there was nothing to escape into")),
            "an absent real log is reported, not failed: {:?}",
            ev.postconditions
        );
    }

    #[test]
    fn a_postcondition_that_could_not_run_is_unclean_and_voids_the_run() {
        let cases: Vec<(&str, PostChecks)> = vec![
            (
                "leak census",
                PostChecks {
                    leaks: Err("cannot list /proc".into()),
                    ..all_held()
                },
            ),
            (
                "host endpoints",
                PostChecks {
                    host: Err("cannot stat /tmp/dot-agent-deck.sock".into()),
                    ..all_held()
                },
            ),
            (
                "host listeners",
                PostChecks {
                    host_listeners: Err("cannot read /proc/net/unix".into()),
                    ..all_held()
                },
            ),
            (
                "deck census",
                PostChecks {
                    decks: Err("cannot list /proc".into()),
                    ..all_held()
                },
            ),
            (
                "real log",
                PostChecks {
                    log: Some((
                        PathBuf::from("/home/op/.local/state/dot-agent-deck/deck.log"),
                        Err("stat: permission denied".into()),
                    )),
                    ..all_held()
                },
            ),
        ];
        for (name, checks) in cases {
            let mut ev = with_tells(&[Verdict::Pass; 4]);
            let clean = judge(&mut ev, checks, &[]);
            assert!(
                !clean,
                "{name}: a check that could not run is not a met one"
            );
            assert!(
                matches!(ev.verdict(), RunVerdict::Incomplete(_)),
                "{name}: {:?}",
                ev.verdict()
            );
            assert_eq!(
                run_outcome(&ev.verdict(), true, clean),
                Outcome::NotPass,
                "{name}"
            );
            assert!(
                ev.postconditions
                    .iter()
                    .any(|p| p.starts_with("**FAILED:**")),
                "{name}: {:?}",
                ev.postconditions
            );
        }
    }

    #[test]
    fn a_postcondition_that_failed_is_unclean_and_voids_the_run() {
        let cases: Vec<(&str, PostChecks)> = vec![
            (
                "a leaked process",
                PostChecks {
                    leaks: Ok(vec!["pid 7 (cwd /runs/agent-x-1/project)".into()]),
                    ..all_held()
                },
            ),
            (
                "a host listener under the sandbox",
                PostChecks {
                    host_listeners: Ok(vec![proc::UnixListener {
                        inode: 9,
                        path: "/runs/agent-x-1/attach.sock".into(),
                    }]),
                    ..all_held()
                },
            ),
            (
                "the real log mentions the sandbox",
                PostChecks {
                    log: Some((
                        PathBuf::from("/home/op/deck.log"),
                        Ok((120, vec!["… /runs/agent-x-1 …".into()])),
                    )),
                    ..all_held()
                },
            ),
        ];
        for (name, checks) in cases {
            let mut ev = with_tells(&[Verdict::Pass; 4]);
            assert!(!judge(&mut ev, checks, &[]), "{name}");
            assert!(
                matches!(ev.verdict(), RunVerdict::Incomplete(_)),
                "{name}: {:?}",
                ev.verdict()
            );
        }
    }

    #[test]
    fn a_baseline_deck_process_that_exited_during_the_run_is_reported_not_failed() {
        let baseline = vec![
            isolation::DeckProcess {
                pid: 42,
                start_time: 7,
                exe: PathBuf::from("/usr/bin/dot-agent-deck"),
            },
            isolation::DeckProcess {
                pid: 43,
                start_time: 8,
                exe: PathBuf::from("/usr/bin/dot-agent-deck"),
            },
        ];
        // pid 43 is still there but with another start time: a different
        // process under a reused pid, so it counts as gone too.
        let now = vec![isolation::DeckProcess {
            pid: 43,
            start_time: 99,
            exe: PathBuf::from("/usr/bin/dot-agent-deck"),
        }];
        let mut ev = with_tells(&[Verdict::Pass; 4]);
        let clean = judge(
            &mut ev,
            PostChecks {
                decks: Ok(now),
                ..all_held()
            },
            &baseline,
        );
        assert!(
            clean,
            "the harness signals no host process; this is a report"
        );
        let line = ev
            .postconditions
            .iter()
            .find(|p| p.contains("baseline deck process"))
            .expect("the census line");
        assert!(line.starts_with("0 of 2"), "{line}");
        assert!(line.contains("pid 42") && line.contains("pid 43"), "{line}");
    }
}

#[cfg(test)]
mod skip_build_tests {
    use super::*;

    const HEAD: &str = "e2bbb2050f00ba5eba11c0ffee00000000000000";

    fn hello(build_version: &str) -> String {
        format!(r#"{{"ok":true,"server_version":10,"build_version":"{build_version}"}}"#)
    }

    #[test]
    fn a_build_id_naming_the_head_is_reported_as_the_binarys_own_claim() {
        let note = skip_build_note(HEAD, &hello("0.41.0-ge2bbb205"));
        assert!(note.contains("build of the commit under test"), "{note}");
        assert!(note.contains("not an independent measurement"), "{note}");
        assert!(!note.contains("STALE"), "{note}");
    }

    #[test]
    fn a_build_id_naming_another_commit_is_called_stale() {
        let note = skip_build_note(HEAD, &hello("0.41.0-g66995314"));
        assert!(note.starts_with("**STALE:**"), "{note}");
        assert!(note.contains("`66995314`") && note.contains(HEAD), "{note}");
    }

    #[test]
    fn a_dirty_build_of_the_head_is_not_the_commit_under_test() {
        let note = skip_build_note(HEAD, &hello("0.41.0-ge2bbb205-dirty"));
        assert!(note.contains("-dirty"), "{note}");
        assert!(note.contains("not the commit under test"), "{note}");
    }

    #[test]
    fn a_build_id_with_no_commit_says_the_commit_is_not_knowable() {
        for id in ["0.41.0-unknown", "0.25.0-gamma.1-unknown", "custom"] {
            let note = skip_build_note(HEAD, &hello(id));
            assert!(note.contains("NOT knowable"), "{id}: {note}");
            assert!(note.contains(HEAD), "{id}: {note}");
        }
    }

    #[test]
    fn a_prerelease_version_does_not_hide_the_commit() {
        let note = skip_build_note(HEAD, &hello("0.25.0-gamma.1-ge2bbb205"));
        assert!(note.contains("build of the commit under test"), "{note}");
    }

    /// Issue #1530: a run that built the branch records the commit its binary
    /// was built from, and only the fetched HEAD itself, clean, is no mismatch.
    #[test]
    fn a_built_run_records_the_commit_built_and_flags_anything_but_the_fetched_head() {
        let (row, mismatch) = built_commit_check(HEAD, &hello("0.41.0-ge2bbb205"));
        assert!(
            row.contains("`e2bbb205`, the branch HEAD it fetched"),
            "{row}"
        );
        assert_eq!(mismatch, None);

        let (row, mismatch) = built_commit_check(HEAD, &hello("0.41.0-g3715d563"));
        assert!(row.contains("NOT the branch HEAD"), "{row}");
        let why = mismatch.expect("another commit is a mismatch");
        assert!(why.contains("3715d563") && why.contains(HEAD), "{why}");

        let (_, mismatch) = built_commit_check(HEAD, &hello("0.41.0-ge2bbb205-dirty"));
        assert!(mismatch.expect("dirty").contains("uncommitted changes"));

        let (_, mismatch) = built_commit_check(HEAD, &hello("0.41.0-unknown"));
        assert!(mismatch.expect("no commit").contains("cannot confirm"));

        let (row, mismatch) = built_commit_check(HEAD, "");
        assert!(row.contains("never ran"), "{row}");
        assert_eq!(mismatch, None, "a run with no hello already cannot pass");
    }

    /// Issue #1530: the clone is re-read after the build, and a HEAD that moved
    /// while Cargo read it — the reported interleaving — refuses the run.
    #[test]
    fn a_clone_that_moved_during_the_build_is_caught() {
        assert_eq!(clone_moved(HEAD, &format!("{HEAD}\n"), ""), None);
        let moved = clone_moved(HEAD, "3715d563aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n", "")
            .expect("another HEAD is caught");
        assert!(moved.contains("moved during the build"), "{moved}");
        assert!(
            moved.contains("3715d563") && moved.contains(HEAD),
            "{moved}"
        );
        assert!(moved.contains("--source-clone"), "{moved}");
        let edited = clone_moved(HEAD, HEAD, " M src/main.rs\n").expect("an edit is caught");
        assert!(edited.contains("tracked modifications"), "{edited}");
    }

    #[test]
    fn a_missing_hello_says_the_commit_is_not_knowable() {
        for raw in ["", "not json", r#"{"ok":true}"#] {
            let note = skip_build_note(HEAD, raw);
            assert!(note.contains("NOT knowable"), "{raw:?}: {note}");
        }
    }
}

/// The trust domains (issue #1212): which target dir a build is given.
#[cfg(test)]
mod domain_tests {
    use super::*;

    fn scratch_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("xver-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn an_opted_in_branch_gets_a_target_dir_of_its_own_beside_the_shared_one() {
        let base = Path::new("/w/dot-agent-deck-xver-target");
        let changed = vec![("build.rs".to_string(), "a build script".to_string())];
        assert_eq!(Domain::of(&[]), Domain::Mainline);
        assert_eq!(Domain::of(&changed), Domain::OptedIn);
        let repo = "vfarcic/dot-agent-deck";
        assert_eq!(Domain::Mainline.dir(base, repo, "x"), base);
        let own = Domain::OptedIn.dir(base, repo, "renovate/lock-file");
        assert!(
            own.to_string_lossy()
                .starts_with("/w/dot-agent-deck-xver-target-opted-in-renovate-lock-file-"),
            "{own:?}"
        );
        assert!(
            !own.starts_with(base) && !base.starts_with(&own),
            "the two domains' dirs must not nest, or one build's bind would reach the other"
        );
        assert_ne!(
            Domain::Mainline.label(repo, "b"),
            Domain::OptedIn.label(repo, "b")
        );
    }

    #[test]
    fn branches_whose_slugs_collide_and_other_repositories_get_their_own_opted_in_dirs() {
        let base = Path::new("/w/t");
        let dirs = [
            Domain::OptedIn.dir(base, "o/r", "feature/x"),
            Domain::OptedIn.dir(base, "o/r", "feature-x"),
            Domain::OptedIn.dir(base, "o/r", "feature/ä"),
            Domain::OptedIn.dir(base, "o/r", "feature/ö"),
            Domain::OptedIn.dir(base, "fork/r", "feature/x"),
        ];
        let unique: std::collections::BTreeSet<_> = dirs.iter().collect();
        assert_eq!(unique.len(), dirs.len(), "{dirs:?}");
        assert_eq!(
            Domain::OptedIn.dir(base, "o/r", "feature/x"),
            dirs[0],
            "the same repository and branch keep their warm dir"
        );
        assert_ne!(
            Domain::Mainline.label("o/r", "b"),
            Domain::Mainline.label("fork/r", "b"),
            "another repository's mainline is another domain"
        );
    }

    #[test]
    fn a_target_dir_is_adopted_only_when_absent_or_empty_and_then_serves_one_domain() {
        let absent = scratch_dir("domain-absent");
        prepare_domain_dir(&absent, "mainline").expect("an absent dir is created");
        prepare_domain_dir(&absent, "mainline").expect("its own domain again");
        let e = prepare_domain_dir(&absent, "opted-in x").unwrap_err();
        assert!(e.contains("serves the trust domain `mainline`"), "{e}");

        let empty = scratch_dir("domain-empty");
        std::fs::create_dir_all(&empty).expect("dir");
        prepare_domain_dir(&empty, "opted-in x").expect("an empty dir is adopted");
        assert_eq!(
            std::fs::read_to_string(empty.join(DOMAIN_MARKER)).expect("marker"),
            "opted-in x\n"
        );

        let legacy = scratch_dir("domain-legacy");
        std::fs::create_dir_all(legacy.join("debug")).expect("dir");
        let e = prepare_domain_dir(&legacy, "mainline").unwrap_err();
        assert!(e.contains("predates the build namespace"), "{e}");
        assert!(
            !legacy.join(DOMAIN_MARKER).exists(),
            "a refused dir is left untouched"
        );
        for d in [absent, empty, legacy] {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

/// A relative path option lands where it names (issue #1453).
#[cfg(test)]
mod path_anchor_tests {
    use super::*;

    /// Set in the re-exec'd child: the `file://` URL of the bare repository it
    /// clones from. Its absence makes [`a_relative_source_clone_child`] a no-op.
    const CHILD: &str = "XVER_TEST_1453_CHILD";
    const CHILD_TEST: &str = "outer::path_anchor_tests::a_relative_source_clone_child";

    fn scratch_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("xver-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("scratch dir");
        std::fs::canonicalize(&d).expect("canonicalize scratch dir")
    }

    #[test]
    fn every_relative_path_option_is_anchored_to_the_invoking_directory() {
        let opts = Opts::parse_from([
            "xver",
            "--branch",
            "b",
            "--old-binary",
            "old/dot-agent-deck",
            "--source-clone",
            "../src",
            "--target-dir",
            "t",
            "--cargo-cache",
            "./c",
            "--runs-root",
            "../../runs",
            "--releases-dir",
            "/abs/releases",
            "--evidence",
            "e.md",
        ])
        .anchored_at(Path::new("/w/repo"));
        assert_eq!(
            opts.old_binary.as_deref(),
            Some(Path::new("/w/repo/old/dot-agent-deck"))
        );
        assert_eq!(
            opts.source_clone.as_deref(),
            Some(Path::new("/w/repo/../src"))
        );
        assert_eq!(opts.target_dir.as_deref(), Some(Path::new("/w/repo/t")));
        assert_eq!(opts.cargo_cache.as_deref(), Some(Path::new("/w/repo/./c")));
        assert_eq!(
            opts.runs_root.as_deref(),
            Some(Path::new("/w/repo/../../runs"))
        );
        assert_eq!(
            opts.releases_dir.as_deref(),
            Some(Path::new("/abs/releases")),
            "an absolute path is kept exactly as given"
        );
        assert_eq!(opts.evidence.as_deref(), Some(Path::new("/w/repo/e.md")));

        let defaults = Opts::parse_from(["xver", "--branch", "b"]).anchored_at(Path::new("/w"));
        assert_eq!(
            defaults.source_clone, None,
            "an omitted path stays omitted, so `run_one` still picks its default"
        );
    }

    #[test]
    fn a_relative_clone_path_is_refused_rather_than_resolved_from_the_parent() {
        let e = create_clone("file:///nonexistent", Path::new("../x")).unwrap_err();
        assert!(e.contains("is relative") && e.contains("#1453"), "{e}");
    }

    /// The bug as the operator met it: the process's own working directory is
    /// `<root>/a/b`, `--source-clone ../x` is given, and the clone must land at
    /// `<root>/a/x`, not at `<root>/x` one directory higher. Only a process
    /// started in that directory reproduces it, so this re-execs the test
    /// binary there rather than changing the working directory of a process
    /// other tests share.
    #[test]
    fn a_relative_source_clone_lands_where_it_names() {
        let root = scratch_dir("source-clone-1453");
        let invoked_from = root.join("a").join("b");
        std::fs::create_dir_all(&invoked_from).expect("invoking dir");
        let origin = root.join("origin.git");
        let mut init = git(&root);
        crate::test_git::isolate(&mut init, &root);
        must_run(
            init.args(["init", "--quiet", "--bare"]).arg(&origin),
            "git init --bare",
        )
        .expect("a bare origin");

        let exe = std::env::current_exe().expect("current_exe: this is a test binary");
        let mut child = Command::new(&exe);
        // The clone in the child is production code, which keeps the operator's
        // git settings, so they are taken off the child itself.
        crate::test_git::isolate(&mut child, &root);
        let out = child
            .args([CHILD_TEST, "--exact", "--nocapture", "--test-threads=1"])
            .current_dir(&invoked_from)
            .env(CHILD, format!("file://{}", origin.display()))
            .output()
            .expect("re-exec this test binary");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "the child clone failed\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}"
        );
        assert!(
            stdout.contains("1 passed"),
            "the child must have run exactly {CHILD_TEST}; zero matches exit 0 too\n{stdout}"
        );
        assert!(
            root.join("a").join("x").join(".git").is_dir(),
            "`../x` from {} must create {}",
            invoked_from.display(),
            root.join("a").join("x").display()
        );
        assert!(
            !root.join("x").exists(),
            "the clone landed one directory too high, at {} (issue #1453)",
            root.join("x").display()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The child half of [`a_relative_source_clone_lands_where_it_names`]: the
    /// command's own path for `--source-clone ../x`, from this process's
    /// working directory — `main`'s [`parse_invocation`], `run_one`'s
    /// [`Opts::clone_path`], and the [`create_clone`] that `new_binary` calls
    /// for a clone that does not exist yet. The rest of `new_binary` fetches
    /// from GitHub and builds, so it is not run here; the live `cargo xver`
    /// run in PR #1498 covered it.
    #[test]
    fn a_relative_source_clone_child() {
        let Ok(url) = std::env::var(CHILD) else {
            return;
        };
        let opts = parse_invocation(["xver", "--branch", "b", "--source-clone", "../x"])
            .expect("parse the invocation");
        let clone = opts.clone_path(Path::new("/never/the/default"));
        create_clone(&url, &clone).expect("git clone");
    }
}
