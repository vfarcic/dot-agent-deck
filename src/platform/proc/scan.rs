//! PRD #386 M1/M2 — the descendant-process scan the shell-activity signal is
//! built on: a process table, a cycle-safe descendant walk over it, and the
//! **structural discriminator** that classifies a pane as busy or idle.
//!
//! Everything here is pure data and compiles on every platform. Only the act of
//! *sampling* the machine is platform code: [`super::process_table`] is
//! implemented in `unix.rs` and is an unconditional `None` in `windows.rs`,
//! matching `foreground_pgid`'s existing contract.
//!
//! ## Why the discriminator is structural
//!
//! A Claude pane always has long-lived children (`npm exec
//! @upstash/context7-mcp`, `engram mcp`, `caffeinate -i -t 300`, …), so a naive
//! "has descendants" test is `true` 100% of the time and would pin every pane
//! at `Working` forever. The measurement behind PRD #386
//! (2026-08-06, Claude Code 2.1.220) found the separation is structural rather
//! than textual: Claude Code `setsid`-detaches its Bash-tool child into a POSIX
//! session of its own, while **every** other child of the agent stays in the
//! agent's session on the pane's tty. So a pane is busy iff the agent has a
//! transitive descendant whose session id differs from the agent's own.
//!
//! ## The CI trap this must never fall into
//!
//! "The descendant has no controlling terminal" looks like the same test on a
//! developer machine and is **vacuous in a container**, where the agent itself
//! has no controlling terminal either — every descendant matches and the pane
//! pins at `Working` forever. [`ProcessInfo::has_controlling_tty`] is therefore
//! recorded as corroborating evidence only; [`descendant_shell_activity`]
//! compares session ids against **the agent's own** and never reads that field
//! to call a process busy.
//!
//! ## A nested terminal is not a detached command (issue #1493)
//!
//! The one place that field IS read points the other way: it can only make a
//! process count for LESS. `dot-agent-deck wrap` — how the deck launches Codex —
//! starts its child on a pseudo-terminal of its own, so that child leads a
//! session of its own *and* has a controlling terminal. To the plain session
//! test that child is a detached descendant from the moment it starts, so every
//! wrapped pane read busy for its whole life and its card sat at `Working` with
//! no prompt sent (and went back to `Working` after every finished turn, because
//! the monitor re-asserts a busy pane whose card reads `Idle`). A session leader
//! that owns a terminal is a terminal session nested inside the pane — the same
//! shape as `tmux`, `script` or `ssh -t` — not a command the agent sent off the
//! pane's terminal, so its subtree is compared against ITS session instead
//! ([`walk_with_reference_session`]). The measured shell-tool shape is
//! unaffected: Claude Code's `setsid`-detached Bash-tool child has no
//! controlling terminal (`tests/shell_activity.rs`), and in the container shape
//! nothing has one, so nothing is re-rooted there either.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

/// One row of the process table: the facts the descendant scan needs about a
/// single process.
///
/// `session_id` is the POSIX session id as reported by `getsid(2)` — **not** by
/// `ps -o sess=`, which prints `0` for a non-root caller on macOS and is
/// useless here. A non-positive value means the session id could not be read
/// (the process exited between the sample and the `getsid` call), and
/// [`descendant_shell_activity`] treats such a row as unclassifiable rather
/// than as "different session".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    /// Process id.
    pub pid: i32,
    /// Parent process id, as sampled. A table sampled non-atomically can
    /// contain a cycle after PID reuse — see [`descendants`].
    pub ppid: i32,
    /// POSIX session id (`getsid(2)`). Non-positive when it could not be read.
    pub session_id: i32,
    /// Whether the process has a controlling terminal. **Corroborating only** —
    /// see this module's docs for why it is never sufficient on its own.
    pub has_controlling_tty: bool,
    /// Whether the process leads its own session (`getsid(pid) == pid`).
    pub session_leader: bool,
    /// The process's command line, **or a statement that this sample did not
    /// read it** — see [`CommandLine`], and issue #862 for why the sample no
    /// longer reads every process's.
    pub command_line: CommandLine,
}

/// What a sample knows about one process's command line (issue #862).
///
/// The bulk process-table sample deliberately does **not** ask `ps` for the
/// `args` column any more, because that column is what made the sample
/// load-sensitive: measured with `strace`, `ps -A -o pid=,ppid=,tty=,args=`
/// opens `/proc/<pid>/cmdline` *and* `/proc/<pid>/environ` for every process on
/// the machine (372 of each on a 382-process box), while
/// `ps -A -o pid=,ppid=,tty=` opens neither. Both of those two go through the
/// kernel's `access_remote_vm()` and therefore take the *target's* `mmap_lock`;
/// `/proc/<pid>/stat` and `/proc/<pid>/status`, which supply `pid`/`ppid`/`tty`,
/// do not. So the argv column made the sample's wall time the sum of every
/// unrelated process's `mmap_lock` wait — the mechanism behind the field
/// measurement in issue #862, where a sample went from ~49 ms idle to 19-20 s
/// under a build storm.
///
/// The argv is still needed, for the [`ShellToolShape`] cross-check — but only
/// for a descendant of one of the sample's roots that sits at a **session
/// boundary**: zero of those on an idle deck, and one per `setsid`-ed shell-tool
/// call on a busy one. So it is read in a second phase, for exactly the pids
/// [`shell_tool_candidates`] reports — a set that deliberately excludes the
/// *subtree below* that boundary, which is where a build's `rustc` and `ld`
/// processes live. This enum exists so the difference between "nothing needed
/// it" and "we wanted it and could not get it" survives into the classifier
/// instead of collapsing into an empty string that silently matches no shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandLine {
    /// The sample read this process's command line. Callers must substring-match
    /// inside it and must never tokenise it: Claude Code's Bash-tool child has
    /// `argc == 3`, with the whole prologue plus the user's command in a single
    /// argv element.
    Read(String),
    /// The sample deliberately did not read it: this process is not a detached
    /// descendant of any root the sample was given, so no cross-check can ever
    /// consult it. The overwhelmingly common case — every process on the machine
    /// except our own panes' detached descendants.
    NotSampled,
    /// The sample tried to read it and could not — the ordinary cause being that
    /// the process exited between the table sample and the argv sample.
    Unavailable,
}

impl CommandLine {
    /// The command line if this sample read it, else `None`.
    pub fn read(&self) -> Option<&str> {
        match self {
            Self::Read(argv) => Some(argv),
            Self::NotSampled | Self::Unavailable => None,
        }
    }
}

/// A measured shell-tool argv fingerprint for one agent kind — the **secondary
/// cross-check**, never the primary test (PRD #386, Open Question 2).
///
/// It exists because the structural test and the argv test fail on *disjoint*
/// sets: the structural test dies if Claude Code stops `setsid`-ing its Bash
/// child and false-positives on an MCP server that detaches itself, neither of
/// which touches the argv; the argv test dies on prologue rewording,
/// `CLAUDE_CODE_SHELL_PREFIX`, sandbox mode, and the missing-snapshot variant,
/// none of which touches the session id.
///
/// It is **data, not an inlined literal**, so an agent whose shell-tool shape
/// has never been measured simply gets no cross-check (callers pass an empty
/// slice) rather than a fingerprint invented for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellToolShape {
    /// The agent kind this shape was measured against, for diagnostics.
    pub agent: &'static str,
    /// Alternative fingerprints. The argv matches this shape when **any**
    /// alternative matches, and an alternative matches when **every** substring
    /// in it occurs in the command line.
    pub alternatives: &'static [&'static [&'static str]],
}

impl ShellToolShape {
    /// Whether `argv` (a whole command line, never tokenised) carries this
    /// shape. An alternative with no substrings never matches — an empty
    /// fingerprint would match every process on the machine.
    pub fn matches(&self, argv: &str) -> bool {
        self.alternatives
            .iter()
            .any(|alt| !alt.is_empty() && alt.iter().all(|needle| argv.contains(needle)))
    }
}

/// Claude Code's Bash-tool command line, in the narrowest form that survived
/// the 2026-08-06 measurement against Claude Code 2.1.220.
///
/// Two alternatives, because the snapshot `source` segment is absent from the
/// no-snapshot variant entirely:
/// - the usual shape — `shell-snapshots/snapshot-` **and** `&& eval `;
/// - the unalias prologue, which survives when the snapshot segment does not.
///
/// Predicates that were measured and rejected are recorded in the PRD, not
/// here: `argv[0] == "/bin/zsh"` (the interpreter follows `CLAUDE_CODE_SHELL` →
/// `$SHELL`), `setopt NO_EXTENDED_GLOB` (zsh-only), `.claude/shell-snapshots`
/// (breaks under `CLAUDE_CONFIG_DIR`), and any form of argv tokenising.
pub const CLAUDE_BASH_TOOL_SHAPE: ShellToolShape = ShellToolShape {
    agent: "claude",
    alternatives: &[
        &["shell-snapshots/snapshot-", "&& eval "],
        &[r"\builtin unalias -- 'unsetenv'"],
    ],
};

/// Every shell-tool argv shape this project has actually **measured**, and
/// nothing else (PRD #386 M3, Open Question 2).
///
/// This is the catalog the daemon's poll loop hands to
/// [`crate::agent_pty::AgentPtyRegistry::shell_foreground_busy_snapshot`], which
/// selects from it **per pane** by agent kind. An agent whose shell-tool shape
/// has never been measured must select nothing from it and fall back to the
/// structural test alone — handing it a fingerprint measured against a
/// *different* product would let the cross-check veto a genuinely detached
/// descendant, and the resulting false negative is silent (the PRD's "the
/// failure mode to watch for is silence, not noise").
///
/// Adding an entry here is therefore a claim that the shape was measured
/// against a live agent of that kind, not that it looks plausible.
pub const MEASURED_SHELL_TOOL_SHAPES: &[ShellToolShape] = &[CLAUDE_BASH_TOOL_SHAPE];

/// Issue #1757: OpenCode 2's private server, as the daemon's OpenCode watch
/// positively identified it for one pane ([`crate::opencode_mode`]) — part of
/// the agent, not a command it ran.
///
/// Measured on OpenCode 2.2.5 (2026-11-10, `status/waiting/009`, PRD #2050's
/// `src/opencode_mode.rs` measurement, and a re-measure for round 2 of the
/// review): `opencode --standalone` (and `opencode mini`) runs on the pane's
/// terminal and starts its private server as a **direct child**, argv
/// `[<path>/opencode, serve, --stdio, --port, 0]`, executable the same OpenCode
/// binary, stdin and stdout a socketpair with the client, in a POSIX session
/// of its own. To the structural test that server is a detached descendant, so
/// every OpenCode 2 card counted it as a background command (and, first
/// sampled in the pane's first turn, as one the agent waits on). The shell
/// tool's commands run under that server, each a session of its own below it,
/// and the deck's server plugin's inbox watcher runs in the server's session.
/// So the walk re-roots at the server ([`walk_with_reference_session`]) the way
/// it does at a nested terminal: its session is the reference for its subtree,
/// and a command detached below it still counts.
///
/// **Identity, not command text.** Matching a command line's text would let
/// any command that merely quotes `opencode serve --stdio` (a shell running
/// it, an argument naming it, a process that forged its argv) hide itself and
/// its session from the count. So this names one process pair the watch
/// identified, and the scan accepts nothing else:
///
/// - the watch found the pane's OpenCode **client** by its executable (not its
///   command text) and its session subcommand, and the server as that client's
///   direct child whose executable is OpenCode and whose argv, read as argv,
///   carries `serve` and `--stdio` ([`crate::opencode_mode::find_client`]) —
///   the first such child, so a second one is a command;
/// - only for a client whose version is **known to be 2.x**: OpenCode 1.x has
///   no private server, and on 1.x the shell tool runs in the client, so a tool
///   that starts `opencode serve --stdio` makes exactly this shape. An unknown
///   version (a wrapper the deck could not probe, or a client that replaced
///   the one a direct spawn was probed as) identifies no server;
/// - the daemon keeps only the pair its watch's last successful look
///   identified, and none after a look that failed;
/// - the scan then re-checks the pair against its own sample
///   ([`is_identified_agent_server`]): that pid, still the client's child, a
///   session boundary below a client that is not itself detached, and a
///   sampled command line whose words are an OpenCode program followed by
///   `serve --stdio` ([`is_opencode_private_server_command`]). A pid reused
///   since the watch looked by a process that fails any of those checks is
///   not exempted. The pair is two numeric pids, not process identities: a
///   process that reuses the server's pid as another `opencode serve --stdio`
///   direct child of the same client, in a session of its own, before the
///   watch's next look (every [`crate::opencode_mode::POLL_INTERVAL`]), is
///   taken for the server, and so is the server after an `exec` that keeps
///   that command line.
///
/// Issue #2441: OpenCode 2.3 adds a process daemon below the server, measured
/// on 2.3.2 as the server's direct child `<cache>/opencode-pty/<ver>/opencode-pty
/// daemon --runtime-dir <state>/opencode/pty --name <uuid>`, leading a session
/// of its own from the first shell command for the rest of the agent's life.
/// The watch names it ([`Self::process_daemon_pid`]) by its executable, for a
/// client known to be 2.3 or later, and the scan re-checks it as it does the
/// server ([`has_process_daemon_shape`]). Unlike the server it runs the
/// shell tool's commands **in its own session**, so the walk re-roots at it
/// and still counts each of its direct children there as a command
/// ([`walk_with_reference_session`]).
///
/// On 2.x a tool's processes run under the private server (measured), so none
/// of them is the client's child. Until the watch has looked at a new pane (it
/// samples every [`crate::opencode_mode::POLL_INTERVAL`]), or when any check
/// fails or a command line was not read, the server counts as a command:
/// an over-count the user can see, never a hidden command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentServer {
    /// The pane's OpenCode client: the server's parent.
    pub client_pid: i32,
    /// The client's private server.
    pub server_pid: i32,
    /// Issue #2441: the server's process daemon (`opencode-pty daemon`), for
    /// a client known to be OpenCode 2.3 or later. `None` when the watch named
    /// none.
    pub process_daemon_pid: Option<i32>,
}

/// Issue #1757: whether `command_line`, a sampled command line (`ps` joins
/// argv with spaces), runs an OpenCode binary as its private server: the
/// program word names an OpenCode binary ([`crate::opencode_version::opencode_name`],
/// by file name) and the next two words are `serve` and `--stdio`, as measured
/// on 2.2.5 (`<path>/opencode serve --stdio --port 0`). Words in fixed
/// positions, not substrings: `bash -c 'opencode serve --stdio'` and
/// `python x.py opencode serve --stdio` are not it. Only ever a re-check of an
/// [`AgentServer`] the watch identified by executable; a program path with a
/// space in it fails it, which counts the server (visible) rather than hiding
/// a command.
pub fn is_opencode_private_server_command(command_line: &str) -> bool {
    let mut words = command_line.split_whitespace();
    words
        .next()
        .and_then(|program| program.rsplit('/').next())
        .is_some_and(crate::opencode_version::opencode_name)
        && words.next() == Some("serve")
        && words.next() == Some("--stdio")
}

/// Every transitive descendant of `root_pid` in `table`, each reported exactly
/// once and never including `root_pid` itself.
///
/// The walk carries a visited set because it **must terminate on a cycle**: a
/// `ppid` table sampled non-atomically can loop back into a branch it just
/// descended after PID reuse, and a naive walk would spin forever inside the
/// daemon's poll task.
pub fn descendants(table: &[ProcessInfo], root_pid: i32) -> Vec<&ProcessInfo> {
    let mut children: HashMap<i32, Vec<&ProcessInfo>> = HashMap::new();
    for row in table {
        children.entry(row.ppid).or_default().push(row);
    }

    let mut visited: HashSet<i32> = HashSet::new();
    visited.insert(root_pid);

    let mut queue: VecDeque<i32> = VecDeque::new();
    queue.push_back(root_pid);

    let mut out: Vec<&ProcessInfo> = Vec::new();
    while let Some(pid) = queue.pop_front() {
        let Some(kids) = children.get(&pid) else {
            continue;
        };
        for kid in kids {
            if !visited.insert(kid.pid) {
                continue;
            }
            out.push(kid);
            queue.push_back(kid.pid);
        }
    }
    out
}

/// Classify a pane as busy (`Some(true)`) or idle (`Some(false)`) from a
/// sampled process table, or `None` when the table cannot answer.
///
/// A pane is **busy** iff `root_pid` has a transitive descendant that is in a
/// different POSIX session than `root_pid` itself — the load-bearing condition,
/// one `getsid` comparison per candidate, immune to any change in what an agent
/// puts on its command line.
///
/// `shapes` is the optional argv cross-check. When it is empty the structural
/// test stands alone (which is what the measurement says already excludes every
/// observed confounder); when it is non-empty a candidate must additionally
/// carry one of the shapes, so a caller can require confirmation for the one
/// agent whose shell-tool shape has actually been measured while leaving the
/// signal purely structural for the rest.
///
/// **When `shapes` is non-empty, `table` must have been sampled with `root_pid`
/// among its roots** (issue #862) — that is what makes the candidates'
/// [`CommandLine`]s present, since the sampler reads a command line for exactly
/// the pids [`shell_tool_candidates`] reports for its roots, which is also the
/// set the cross-check below iterates. A candidate that reaches the cross-check
/// as [`CommandLine::NotSampled`] means those two sets disagreed; it is read as
/// "not a match" and logged at `warn`, because inventing a match from a command
/// line nobody read would pin the pane at `Working` forever. With an empty
/// `shapes` no command line is read at all, so the roots do not matter.
///
/// `None` means "no answer available": `root_pid` is not in the table (it
/// exited, or the table was sampled from another PID namespace), or its own
/// session id could not be read. `None` is deliberately not folded into
/// `Some(false)` — the caller must be able to leave a pane's status alone
/// rather than assert it is idle.
///
/// Note what this does **not** consult: [`ProcessInfo::has_controlling_tty`].
/// A bare no-controlling-terminal test collapses in a container, where the
/// agent has no terminal either; see this module's docs.
pub fn descendant_shell_activity(
    table: &[ProcessInfo],
    root_pid: i32,
    shapes: &[ShellToolShape],
) -> Option<bool> {
    qualifying_command_sessions(table, root_pid, shapes).map(|sessions| !sessions.is_empty())
}

/// Issue #1678: the distinct POSIX sessions below `root_pid` that
/// [`descendant_shell_activity`] counts as busy — the background-command count
/// a card shows after its agent's turn ended.
///
/// Exactly the candidates the bool path accepts, deduplicated by session id:
/// with no `shapes`, every detached descendant's session (the structural test);
/// with `shapes`, each session-boundary candidate ([`shell_tool_candidates`])
/// whose command line carries one of them — the cross-check applied to EVERY
/// candidate, so a matched session never admits an unmatched one beside it.
/// A process tree inside one session counts once, and the walk re-roots at a
/// nested terminal session as [`detached_descendants`] does, so a wrapped
/// agent's inner PTY is never itself a command. A session nested inside a
/// detached one counts as a session of its own; the one exception, which
/// merges two sessions in a card's displayed count and nowhere else, is
/// selected per pane ([`command_sessions_in_pane`]).
///
/// `None` has [`descendant_shell_activity`]'s meaning — no answer — and must not
/// be read as zero. Same table, same columns: it reads no command line or
/// `/proc` entry the bool path did not (issue #862).
pub fn qualifying_command_sessions(
    table: &[ProcessInfo],
    root_pid: i32,
    shapes: &[ShellToolShape],
) -> Option<HashSet<i32>> {
    qualifying_command_sessions_with_server(table, root_pid, shapes, None)
}

/// Issue #1757: [`qualifying_command_sessions`] for a pane whose agent runs a
/// server of its own in a session of its own, identified as `server`
/// ([`AgentServer`]): that server is part of the agent, so the walk re-roots
/// at it as it does at a nested terminal. Its own session is never a command,
/// and nor is anything in it; a command detached below it still counts. With
/// `None`, or when the sample does not bear the identity out
/// ([`is_identified_agent_server`]), this is [`qualifying_command_sessions`].
///
/// It reads no command line [`command_line_targets`] did not already have
/// sampled: the server is a session boundary of the plain walk, which is the
/// set that function reads, so this re-rooting adds no argv read (issue #862).
/// A server row whose command line was not read is not re-rooted, so it
/// counts as before.
pub fn qualifying_command_sessions_with_server(
    table: &[ProcessInfo],
    root_pid: i32,
    shapes: &[ShellToolShape],
    server: Option<AgentServer>,
) -> Option<HashSet<i32>> {
    qualifying_command_sessions_in_pane(table, root_pid, shapes, server, None)
}

/// Issue #1757: a sandbox wrapper an agent runs each command under, whose
/// nested sessions a card displays as one command ([`command_sessions_in_pane`]).
/// Selected per pane from the agent kind the registry holds for it, never
/// inferred from the process table, so only a pane the registry knows as that
/// agent pairs any sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandWrapper {
    /// Codex's Linux sandbox, as measured on codex-cli 0.164.0 (Linux,
    /// 2026-11-11: the trees `status/waiting/024` printed, and a re-measure with
    /// `codex sandbox -- /bin/bash -c 'sleep 20'`). Codex's exec tool starts
    /// each command as `<CODEX_HOME>/tmp/arg0-linux/codex-arg0<random>/codex-linux-sandbox
    /// --sandbox-policy-cwd <dir> … --permission-profile <json> -- <command>`
    /// (Codex runs itself through that `codex-linux-sandbox` link) in a session
    /// of its own (its pid is that session's id) as a direct child of the
    /// agent; its one child
    /// is `bwrap … --new-session … --argv0 codex-linux-sandbox -- …` in the
    /// same session; and bubblewrap's one child is `codex-linux-sandbox …
    /// --apply-seccomp-then-exec -- <command>`, leader of a second session that
    /// `--new-session` created, which runs the command. Two sessions, one
    /// command: counting both read `Background: 2 commands`.
    ///
    /// The match pairs the two sessions for the displayed command count only
    /// ([`CommandSessions::same_command`]); both stay in the raw set. It reads
    /// the two wrappers' command lines and the tree's shape, never an
    /// executable's identity (issue #862 keeps the sample to the session
    /// boundaries' argv), so a process can forge the chain: two
    /// self-titled session leaders with any sole child between them. At worst
    /// that under-counts the displayed number by one; it cannot hide a command
    /// from the busy reading or from the Waiting decision, which read every raw
    /// session with its own first-seen age.
    CodexLinuxSandbox,
}

/// Issue #1757: the qualifying POSIX sessions below one pane
/// ([`command_sessions_in_pane`]), raw, with the pairs a [`CommandWrapper`]
/// match says are one command.
///
/// `sessions` is every qualifying session, uncollapsed: what the busy reading
/// and each session's own first-seen age (and so the Waiting decision) are
/// computed from. `same_command` maps the inner session of each matched
/// wrapper chain to its outer session, both in `sessions`, and is consulted
/// only to count commands for display ([`Self::commands`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandSessions {
    /// Every qualifying session.
    pub sessions: HashSet<i32>,
    /// Inner session → outer session of each matched wrapper chain.
    pub same_command: HashMap<i32, i32>,
}

impl CommandSessions {
    /// Whether no session qualifies: the pane is structurally idle.
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// The session that stands for `session`'s command in the displayed count:
    /// its paired outer session when that one is in `sessions`, else itself.
    pub fn command_of(&self, session: i32) -> i32 {
        self.same_command
            .get(&session)
            .copied()
            .filter(|outer| self.sessions.contains(outer))
            .unwrap_or(session)
    }

    /// One session per command, for display: `sessions` without the inner
    /// session of each matched chain.
    pub fn commands(&self) -> HashSet<i32> {
        self.sessions
            .iter()
            .map(|session| self.command_of(*session))
            .collect()
    }

    /// These sessions without the ones that had ended: every process the table
    /// lists in the session has, by `probe` (asked now, after the sample). An
    /// agent's own helper of a few milliseconds, caught by one sample, would
    /// otherwise read as a command until the next.
    ///
    /// A process that has exited and is not reaped yet has ended, although `ps`
    /// still prints a command line for it. A program whose main thread alone
    /// exited has not, although `ps` prints the same `<defunct>` for it: the
    /// probe tells them apart ([`super::probe_command`]). One whose pid is free has too,
    /// unless the sample read its command line while it ran: that one outlived
    /// both reads and counts. A session with any other process stays. A process
    /// that joined the session after the table was read is not in it, so a
    /// session that lives on only through one is left out until the next
    /// sample.
    pub fn without_ended(
        mut self,
        table: &[ProcessInfo],
        probe: impl Fn(i32) -> super::ProcessProbe,
    ) -> Self {
        let ended = |row: &ProcessInfo| match probe(row.pid) {
            super::ProcessProbe::Exited => true,
            super::ProcessProbe::Absent => row
                .command_line
                .read()
                .is_none_or(|argv| argv.ends_with(PS_DEFUNCT)),
            super::ProcessProbe::Started(_) | super::ProcessProbe::Unknown => false,
        };
        self.sessions.retain(|session| {
            let mut rows = table
                .iter()
                .filter(|row| row.session_id == *session)
                .peekable();
            rows.peek().is_none() || rows.any(|row| !ended(row))
        });
        let sessions = &self.sessions;
        self.same_command
            .retain(|inner, outer| sessions.contains(inner) && sessions.contains(outer));
        self
    }
}

/// What `ps` ends the command line of an exited, unreaped process with
/// (procps-ng 4.0.4: `[true] <defunct>`), and that of a running program whose
/// main thread exited. Believed only of a pid that is free
/// by now ([`CommandSessions::without_ended`]), so a running process that
/// writes it into its own command line still counts.
const PS_DEFUNCT: &str = "<defunct>";

impl From<HashSet<i32>> for CommandSessions {
    /// Sessions with no pairs: each is a command of its own.
    fn from(sessions: HashSet<i32>) -> Self {
        Self {
            sessions,
            same_command: HashMap::new(),
        }
    }
}

/// Issue #1757: the file name of the program word both stages of Codex's
/// Linux sandbox carry, as measured: the outer stage's is a path to the link
/// Codex runs itself through (`<CODEX_HOME>/tmp/arg0-linux/codex-arg0<random>/codex-linux-sandbox`,
/// `status/waiting/024`; the bare name under `codex sandbox`), and the inner
/// stage's is the bare name bubblewrap's `--argv0` sets.
const CODEX_LINUX_SANDBOX_PROGRAM: &str = "codex-linux-sandbox";

/// Issue #1757: the option that marks the inner stage of Codex's Linux
/// sandbox — measured as the last word before the `--` that starts the command.
const CODEX_APPLY_SECCOMP_THEN_EXEC: &str = "--apply-seccomp-then-exec";

/// Issue #2950: an option Codex 0.178.0 puts, once or more, between the inner
/// stage's program word and `--sandbox-policy-cwd` (measured:
/// `codex-linux-sandbox --launcher-statm-fd=10 --launcher-statm-fd=9
/// --sandbox-policy-cwd …`). Skipped when a stage is read; 0.164.0 had none.
const CODEX_LAUNCHER_STATM_FD: &str = "--launcher-statm-fd=";

/// Which stage of Codex's Linux sandbox a sampled command line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodexSandboxStage {
    /// The wrapper Codex's exec tool starts, in a session of its own.
    Outer,
    /// The wrapper bubblewrap starts in the session `--new-session` created.
    Inner,
}

/// Issue #1757: read `command_line` (a sampled command line, `ps` joining argv
/// with spaces) as a stage of Codex's Linux sandbox, by words in fixed
/// positions, never substrings: the program word's file name exactly
/// [`CODEX_LINUX_SANDBOX_PROGRAM`], the next word (after any
/// [`CODEX_LAUNCHER_STATM_FD`] options) `--sandbox-policy-cwd`, and a
/// standalone `--` with a command after it. The inner stage is the one whose
/// last word before that `--` is [`CODEX_APPLY_SECCOMP_THEN_EXEC`]; the outer
/// stage carries that word nowhere before it. Anything else — unread, another
/// program, the word somewhere else — is neither. A path with a space in it
/// can shift the words; such a misreading can only fail to recognise a chain,
/// which leaves its sessions counted (visible) rather than hiding one.
fn codex_sandbox_stage(command_line: &CommandLine) -> Option<CodexSandboxStage> {
    let mut words: Vec<&str> = command_line.read()?.split_whitespace().collect();
    if words.first().and_then(|program| program.rsplit('/').next())
        != Some(CODEX_LINUX_SANDBOX_PROGRAM)
    {
        return None;
    }
    let launcher_options = words[1..]
        .iter()
        .take_while(|word| word.starts_with(CODEX_LAUNCHER_STATM_FD))
        .count();
    words.drain(1..1 + launcher_options);
    if words.get(1) != Some(&"--sandbox-policy-cwd") {
        return None;
    }
    let separator = words.iter().position(|word| *word == "--")?;
    if separator + 1 >= words.len() {
        return None;
    }
    let options = &words[..separator];
    if options.last() == Some(&CODEX_APPLY_SECCOMP_THEN_EXEC) {
        Some(CodexSandboxStage::Inner)
    } else if options.contains(&CODEX_APPLY_SECCOMP_THEN_EXEC) {
        None
    } else {
        Some(CodexSandboxStage::Outer)
    }
}

/// Issue #1757: [`qualifying_command_sessions_with_server`] for a pane whose
/// agent runs each command under `wrapper` ([`CommandWrapper`], chosen by the
/// pane's agent kind), one session per command as a card displays them:
/// [`command_sessions_in_pane`]'s [`CommandSessions::commands`]. With `None`
/// it is exactly [`qualifying_command_sessions_with_server`].
///
/// This is the displayed count's set, not the set a pane's background ages
/// are kept for: those come from [`command_sessions_in_pane`]'s raw
/// `sessions`, so a wrapper match cannot hide a session's own first-seen age.
pub fn qualifying_command_sessions_in_pane(
    table: &[ProcessInfo],
    root_pid: i32,
    shapes: &[ShellToolShape],
    server: Option<AgentServer>,
    wrapper: Option<CommandWrapper>,
) -> Option<HashSet<i32>> {
    command_sessions_in_pane(table, root_pid, shapes, server, wrapper, &HashSet::new())
        .map(|sessions| sessions.commands())
}

/// Issue #1757: the qualifying sessions below a pane whose agent runs each
/// command under `wrapper`, raw, with the pairs that wrapper says are one
/// command ([`CommandSessions`]).
///
/// `sessions` is exactly [`qualifying_command_sessions_with_server`]'s set,
/// whatever `wrapper` is: no session is ever removed from it. With
/// [`CommandWrapper::CodexLinuxSandbox`], `same_command` pairs the inner
/// sandbox session of each chain that matches the measured wrapper in every
/// link with the outer session ([`codex_linux_sandbox_pairs`]). Pairing comes
/// after qualification, so a session that does not itself qualify is never
/// paired, and nothing outside the wrapper chain is: a session a command
/// starts below the inner stage, or a nested session below any other detached
/// process, is a command of its own.
///
/// It reads no command line [`command_line_targets`] did not already have
/// sampled (issue #862): both wrapper stages it reads are session boundaries
/// of the plain walk — the outer's parent is the agent, in another session,
/// and the inner's parent is bubblewrap, in the outer session — and bubblewrap,
/// which is not a boundary and whose command line is not read, is checked by
/// its position in the tree alone. That is why a match is trusted for the
/// displayed count only ([`CommandWrapper::CodexLinuxSandbox`]).
///
/// Issue #2950: `codex_daemons` are the pids of this pane's Codex app-server
/// daemon ([`codex_app_server_daemon_candidates`], each confirmed by its
/// executable). They are part of the agent, so neither they nor anything in
/// their sessions is a command, and a command detached below one still counts.
pub fn command_sessions_in_pane(
    table: &[ProcessInfo],
    root_pid: i32,
    shapes: &[ShellToolShape],
    server: Option<AgentServer>,
    wrapper: Option<CommandWrapper>,
    codex_daemons: &HashSet<i32>,
) -> Option<CommandSessions> {
    let walk = walk_with_reference_session(table, root_pid, server, codex_daemons)?;
    let sessions = qualifying_sessions_of_walk(&walk, table, root_pid, shapes);
    let same_command = match wrapper {
        Some(CommandWrapper::CodexLinuxSandbox) => {
            codex_linux_sandbox_pairs(&walk, table, &sessions)
        }
        None => HashMap::new(),
    };
    Some(CommandSessions {
        sessions,
        same_command,
    })
}

/// Issue #1757: pair, inner session → outer session, each chain among the
/// qualifying `sessions` shaped exactly like Codex's Linux sandbox
/// ([`CommandWrapper::CodexLinuxSandbox`]), in every link:
///
/// - the **outer** wrapper: a walked row whose command line reads as the outer
///   stage ([`codex_sandbox_stage`]), the leader of its own session (pid equal
///   to session id), that session qualifying, and its parent in the session it
///   is compared against — the outermost detached session on its branch, as
///   the agent starts it;
/// - **bubblewrap**: the outer wrapper's only child in the table, in the outer
///   session and not a leader;
/// - the **inner** wrapper: bubblewrap's only child in the table, whose command
///   line reads as the inner stage, the leader of a session of its own that
///   qualifies.
///
/// Any link missing, extra, unread or unreadable (a session id of 0 or less)
/// leaves the two sessions unpaired: an over-count the user can see. One
/// wrapper chain is one command, so a chain pairs no session but the one at
/// its inner stage. A pair only merges two sessions in the displayed count;
/// both stay in the raw set ([`CommandSessions`]).
fn codex_linux_sandbox_pairs(
    walk: &[Walked<'_>],
    table: &[ProcessInfo],
    sessions: &HashSet<i32>,
) -> HashMap<i32, i32> {
    let row_of: HashMap<i32, &ProcessInfo> = table.iter().map(|row| (row.pid, row)).collect();
    let mut children: HashMap<i32, Vec<&ProcessInfo>> = HashMap::new();
    for row in table {
        children.entry(row.ppid).or_default().push(row);
    }
    let only_child = |pid: i32| match children.get(&pid).map(Vec::as_slice) {
        Some([child]) => Some(*child),
        _ => None,
    };
    let mut pairs = HashMap::new();
    for Walked {
        row: outer,
        reference,
        ..
    } in walk
    {
        if outer.session_id <= 0
            || outer.pid != outer.session_id
            || !sessions.contains(&outer.session_id)
            || row_of.get(&outer.ppid).map(|parent| parent.session_id) != Some(*reference)
            || codex_sandbox_stage(&outer.command_line) != Some(CodexSandboxStage::Outer)
        {
            continue;
        }
        let Some(bwrap) = only_child(outer.pid) else {
            continue;
        };
        if bwrap.session_id != outer.session_id || bwrap.pid == bwrap.session_id {
            continue;
        }
        let Some(inner) = only_child(bwrap.pid) else {
            continue;
        };
        if inner.session_id > 0
            && inner.pid == inner.session_id
            && inner.session_id != outer.session_id
            && sessions.contains(&inner.session_id)
            && codex_sandbox_stage(&inner.command_line) == Some(CodexSandboxStage::Inner)
        {
            pairs.insert(inner.session_id, outer.session_id);
        }
    }
    pairs
}

/// The qualifying sessions of an already-walked pane
/// ([`walk_with_reference_session`]): the body of
/// [`qualifying_command_sessions_with_server`].
fn qualifying_sessions_of_walk(
    walk: &[Walked<'_>],
    table: &[ProcessInfo],
    root_pid: i32,
    shapes: &[ShellToolShape],
) -> HashSet<i32> {
    // Issue #2441: the commands below a process daemon the walk re-rooted at
    // (one the watch named) are not detached from it, so the cross-check below
    // never sees them; they count by the key the walk gave them. A named
    // daemon exists only on an OpenCode pane, which has no shapes, so this
    // adds nothing on a pane with shapes in practice.
    let rerooted_commands = walk
        .iter()
        .filter(|walked| !walked.is_detached())
        .filter_map(|walked| walked.daemon_command);
    // A row whose session id could not be read is unclassifiable, not
    // "different" — counting it as different would turn an exit racing the
    // sample into a false `Working`.
    let detached = walk
        .iter()
        .filter(|walked| walked.is_detached())
        .map(|walked| walked.row);
    // The structural test has already answered. `shapes` is the optional argv
    // cross-check on top of it, and an empty `shapes` means the caller asked for
    // the structural test alone — in which case no command line is consulted
    // here, beyond the OpenCode server and process-daemon shapes the walk read
    // from rows the sample had already read (issue #2441).
    if shapes.is_empty() {
        return walk.iter().filter_map(Walked::command).collect();
    }
    let session_of: HashMap<i32, i32> = table.iter().map(|row| (row.pid, row.session_id)).collect();
    let mut sessions: HashSet<i32> = rerooted_commands.collect();
    // The cross-check consults the SESSION-BOUNDARY subset, not every detached
    // descendant — see [`shell_tool_candidates`] for why that is both correct
    // for the measured shape and the difference between reading one command
    // line and reading a whole build tree's. The walk hands back the rows
    // themselves, so no per-candidate table search is needed.
    for candidate in detached.filter(|row| {
        session_of
            .get(&row.ppid)
            .is_none_or(|parent_session| *parent_session != row.session_id)
    }) {
        match &candidate.command_line {
            CommandLine::Read(argv) => {
                if shapes.iter().any(|shape| shape.matches(argv)) {
                    sessions.insert(candidate.session_id);
                }
            }
            // Wanted and not obtained. Ordinary and expected: the process
            // exited between the table sample and the argv sample, and a
            // command line that no longer exists is not running anything, so
            // "not a match" is the right reading.
            CommandLine::Unavailable => continue,
            // Should be unreachable, and it is the one case worth a log line.
            // The sampler fills the command line for exactly the pids
            // `shell_tool_candidates` reports (see `super::process_table`), and
            // this loop visits that same boundary set, so reaching here means
            // the table was sampled for different roots than it is being
            // classified for — which would suppress the signal *silently*, the
            // failure mode PRD #386 exists to end. Treated as "not a match"
            // rather than as a match, because inventing a busy reading from a
            // command line nobody read would pin the pane at `Working`.
            CommandLine::NotSampled => {
                tracing::warn!(
                    root_pid,
                    candidate_pid = candidate.pid,
                    "shell-activity: a detached descendant reached the argv cross-check with no \
                     command line sampled; the process-table sampler and the classifier disagree \
                     about which pids need one, so this pane's signal is suppressed"
                );
                continue;
            }
        }
    }
    sessions
}

/// The **structural half** of [`descendant_shell_activity`] on its own: the pids
/// of `root_pid`'s transitive descendants that sit in a different POSIX session
/// than `root_pid` itself, in walk order.
///
/// `None` has exactly [`descendant_shell_activity`]'s meaning — "no answer
/// available": `root_pid` is not in the table, or its own session id could not
/// be read. An empty `Vec` is the positive statement that the root has no
/// detached descendant, i.e. structurally idle.
///
/// This is the **structural test** and nothing else. Which processes a
/// cross-check could ever need the command line of is the narrower
/// [`shell_tool_candidates`] (issue #862), which both the two-phase sampler and
/// [`descendant_shell_activity`]'s cross-check call — sharing that function is
/// what keeps those two sets identical rather than merely intended to be.
pub fn detached_descendants(table: &[ProcessInfo], root_pid: i32) -> Option<Vec<i32>> {
    Some(
        walk_with_reference_session(table, root_pid, None, &HashSet::new())?
            .into_iter()
            // A row whose session id could not be read is unclassifiable, not
            // "different" — counting it as different would turn an exit racing
            // the sample into a false `Working`.
            .filter(Walked::is_detached)
            .map(|walked| walked.row.pid)
            .collect(),
    )
}

/// Is `row` a terminal session nested inside the pane — a session leader with a
/// controlling terminal of its own, which is what `dot-agent-deck wrap` makes of
/// the agent it hosts? See this module's docs (issue #1493).
fn is_nested_terminal_session(row: &ProcessInfo) -> bool {
    row.session_leader && row.has_controlling_tty && row.session_id > 0
}

/// Issue #1757: is `row` the server `server` names ([`AgentServer`]), as this
/// sample shows it? Its pid, its parent the identified client, the client not
/// itself detached from `reference` (the session the client's branch is
/// compared against), `row` a session boundary in a session of its own, and
/// its sampled command line an OpenCode private server's
/// ([`is_opencode_private_server_command`]). Any of that failing, or unread,
/// is "not the server".
fn is_identified_agent_server(
    row: &ProcessInfo,
    reference: i32,
    session_of: &HashMap<i32, i32>,
    server: AgentServer,
) -> bool {
    row.pid == server.server_pid
        && row.ppid == server.client_pid
        && session_of.get(&server.client_pid) == Some(&reference)
        && row.session_id > 0
        && row.session_id != reference
        && row
            .command_line
            .read()
            .is_some_and(is_opencode_private_server_command)
}

/// Issue #2441: whether `row` has the shape of an OpenCode private server's
/// process daemon in this sample: the leader of a session of its own whose
/// sampled command line is an OpenCode process daemon's
/// ([`is_opencode_process_daemon_command`]), below `parent`, a process in
/// another session whose sampled command line is an OpenCode private server's
/// ([`is_opencode_private_server_command`]). Both are session boundaries of
/// the plain walk, so both command lines are read whenever the pane is
/// sampled (issue #862). Any of that failing, or unread, is "not the daemon".
///
/// The shape alone exempts nothing: it only keys each command the process
/// runs in its session on its own ([`walk_with_reference_session`]), which
/// can split a count but never hide a command. The process itself is exempt
/// only when the watch named both it and its server
/// ([`AgentServer::process_daemon_pid`]).
fn has_process_daemon_shape(row: &ProcessInfo, parent: Option<&ProcessInfo>) -> bool {
    row.session_leader
        && row.session_id > 0
        && row
            .command_line
            .read()
            .is_some_and(is_opencode_process_daemon_command)
        && parent.is_some_and(|parent| {
            parent.pid == row.ppid
                && parent.session_id > 0
                && parent.session_id != row.session_id
                && parent
                    .command_line
                    .read()
                    .is_some_and(is_opencode_private_server_command)
        })
}

/// Issue #2441: whether `command_line`, a sampled command line (`ps` joins
/// argv with spaces), runs OpenCode's process daemon: the program word's file
/// name is `opencode-pty` and the next word is `daemon`, as measured on
/// OpenCode 2.3.2 (`<cache>/opencode/bin/opencode-pty/<ver>/opencode-pty daemon
/// --runtime-dir <state>/opencode/pty --name <uuid>`). Words in fixed
/// positions, not substrings: `bash -c 'opencode-pty daemon'` is not it. Only
/// ever a re-check of a daemon the watch identified by executable
/// ([`AgentServer::process_daemon_pid`]); a program path with a space in it
/// fails it, which counts the daemon (visible) rather than hiding a command.
pub fn is_opencode_process_daemon_command(command_line: &str) -> bool {
    let mut words = command_line.split_whitespace();
    words
        .next()
        .and_then(|program| program.rsplit('/').next())
        .is_some_and(|name| name.strip_suffix(".exe").unwrap_or(name) == OPENCODE_PROCESS_DAEMON)
        && words.next() == Some("daemon")
}

/// Issue #2441: the file name of OpenCode's process daemon's executable, as
/// measured on 2.3.2 (`~/.cache/opencode/bin/opencode-pty/<ver>/opencode-pty`).
pub const OPENCODE_PROCESS_DAEMON: &str = "opencode-pty";

/// Issue #2950: the two processes of a Codex home's app-server daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodexDaemonRole {
    /// `codex app-server --listen unix:// … --managed-daemon`, which runs the
    /// turns, and so the commands, of every Codex attached to it.
    Server,
    /// `codex app-server daemon pid-update-loop`, which updates the server and
    /// then starts the new one as its own child.
    Updater,
}

/// Issue #2950: read `command_line`, a sampled command line, as one of the two
/// processes of Codex's app-server daemon, as measured on 0.178.0 and 0.180.0.
/// The program is everything before the first ` app-server `, so a home with a
/// space in its path still reads. The command line alone exempts nothing: see
/// [`codex_app_server_daemon_candidates`].
fn codex_daemon_role(command_line: &CommandLine) -> Option<CodexDaemonRole> {
    let (program, arguments) = command_line.read()?.split_once(" app-server ")?;
    if !is_codex_app_server_daemon_executable(Path::new(program)) {
        return None;
    }
    let words: Vec<&str> = arguments.split_whitespace().collect();
    if words == ["daemon", "pid-update-loop"] {
        Some(CodexDaemonRole::Updater)
    } else if words.starts_with(&["--listen", "unix://"]) && words.contains(&"--managed-daemon") {
        Some(CodexDaemonRole::Server)
    } else {
        None
    }
}

/// Issue #2950: whether `path` is the `codex` a Codex home keeps for its
/// app-server daemon: `<home>/packages/app-server-daemon/releases/<release>/bin/codex`.
/// Asked of a process's executable as the system reports it, where Linux adds
/// ` (deleted)` once an update has removed the release a process still runs.
pub fn is_codex_app_server_daemon_executable(path: &Path) -> bool {
    let Some(path) = path.to_str() else {
        return false;
    };
    let path = path.strip_suffix(" (deleted)").unwrap_or(path);
    let mut parts = path.rsplit('/');
    parts.next() == Some("codex")
        && parts.next() == Some("bin")
        && parts.next().is_some_and(|release| !release.is_empty())
        && parts.next() == Some("releases")
        && parts.next() == Some("app-server-daemon")
        && parts.next() == Some("packages")
}

/// Issue #2950: the processes below `root_pid` that have the place and the
/// command line of the agent's own Codex app-server daemon. The caller must
/// still confirm each one's executable
/// ([`is_codex_app_server_daemon_executable`]) before it passes them to
/// [`command_sessions_in_pane`], because any program can carry any command
/// line; one whose executable cannot be read stays counted (visible).
///
/// Measured on Codex 0.178.0 (Linux, 2026-12-23): a Codex started with no `-c`
/// override, which is how a launcher starts it (the deck's wrapper adds its
/// embedded-mode pair only when it starts Codex itself, issue #2002), starts
/// the server and the updater as two direct children, each leading a session
/// of its own with no terminal. To the structural test both are running
/// commands, for as long as Codex lives. The commands Codex runs are the
/// server's children, each in a session of its own, and its
/// `codex-code-mode-host` stays in the server's session. So the walk re-roots
/// at both processes, and a command below the server still counts.
///
/// The place: a session leader whose parent is in the session its branch is
/// compared against, as the agent starts it, or whose parent is such an
/// updater, which starts the server again after an update. A daemon that a
/// command started is below that command's session, so it is not one of these.
///
/// The server is one per Codex home, so a second Codex on the same home starts
/// none and its commands run below the first one's server: they count for the
/// first one's pane, and for no pane once the first Codex has exited and the
/// server has been reparented. The process table does not say which Codex a
/// command belongs to.
///
/// Both processes are session boundaries of the plain walk, so their command
/// lines are read whenever the pane is sampled (issue #862).
pub fn codex_app_server_daemon_candidates(table: &[ProcessInfo], root_pid: i32) -> Vec<i32> {
    // Nearly every sample has none, and then there is nothing to walk for.
    if !table
        .iter()
        .any(|row| codex_daemon_role(&row.command_line).is_some())
    {
        return Vec::new();
    }
    let Some(walk) = walk_with_reference_session(table, root_pid, None, &HashSet::new()) else {
        return Vec::new();
    };
    let session_of: HashMap<i32, i32> = table.iter().map(|row| (row.pid, row.session_id)).collect();
    let mut updaters: HashSet<i32> = HashSet::new();
    let mut found = Vec::new();
    // Breadth first, so an updater is seen before the server it started.
    for walked in walk {
        let row = walked.row;
        if !walked.is_detached()
            || !row.session_leader
            || !(session_of.get(&row.ppid) == Some(&walked.reference)
                || updaters.contains(&row.ppid))
        {
            continue;
        }
        let Some(role) = codex_daemon_role(&row.command_line) else {
            continue;
        };
        if role == CodexDaemonRole::Updater {
            updaters.insert(row.pid);
        }
        found.push(row.pid);
    }
    found
}

/// One row of a pane's walk ([`walk_with_reference_session`]).
#[derive(Debug, Clone, Copy)]
struct Walked<'a> {
    row: &'a ProcessInfo,
    /// The session `row` is compared against.
    reference: i32,
    /// Issue #2441: the command `row` belongs to when it runs in the session
    /// of a process with an OpenCode process daemon's shape
    /// ([`has_process_daemon_shape`]): the pid of the daemon's direct child on
    /// its branch, which stands for that command where a session id would
    /// anywhere else. `None` everywhere else, the daemon's own row included.
    daemon_command: Option<i32>,
}

impl Walked<'_> {
    /// Whether `row` is in another session than the one it is compared
    /// against. A row whose session id could not be read is unclassifiable,
    /// not "different".
    fn is_detached(&self) -> bool {
        self.row.session_id > 0 && self.row.session_id != self.reference
    }

    /// The key of the command `row` counts toward, if it counts: the process
    /// daemon's command it belongs to ([`Self::daemon_command`]), else its own
    /// session when it is detached.
    fn command(&self) -> Option<i32> {
        self.daemon_command
            .or_else(|| self.is_detached().then_some(self.row.session_id))
    }
}

/// [`descendants`] of `root_pid`, each paired with the session id it must be
/// compared against: `root_pid`'s own, except below a nested terminal session
/// ([`is_nested_terminal_session`]) or, issue #1757, the agent's identified
/// server ([`is_identified_agent_server`], only with a `server`), whose
/// subtree is compared against that session. Such a session's leader is
/// reported with its own session as its reference, so it is never detached
/// from itself. The server is one pid, so nothing else on any branch is
/// re-rooted as it: a `serve --stdio` a tool starts, below the server or
/// beside it, is a command like any other. `None` has
/// [`detached_descendants`]'s meaning.
///
/// Issue #2441: OpenCode 2.3's process daemon runs the shell tool's commands
/// as its direct children **in its own session**. So below any process with
/// the daemon's shape ([`has_process_daemon_shape`]) each direct child in the
/// daemon's session is a command of its own, keyed by its pid, and every row
/// below it still in that session belongs to it ([`Walked::daemon_command`]).
/// A row below it in another session counts by its own session, as anywhere
/// else. The walk re-roots at the daemon, so the daemon itself is not a
/// command, only when it is the one `server` names
/// ([`AgentServer::process_daemon_pid`]) and its parent is the server this
/// walk identified; until then the daemon counts by its own session. The
/// keying does not wait for the naming, because a command's key must not
/// change when the watch looks (every [`crate::opencode_mode::POLL_INTERVAL`]):
/// the daemon starts with the agent's first shell command, and the watch can
/// name the server and the daemon only after it, and a command whose key
/// changed would read as a new command first seen after its turn.
///
/// Issue #2950: the walk also re-roots at each pid in `codex_daemons`, the
/// pane's own Codex app-server daemon ([`codex_app_server_daemon_candidates`]).
///
/// Same visited-set walk as [`descendants`], for the same reason: it must
/// terminate on a cycle.
fn walk_with_reference_session<'t>(
    table: &'t [ProcessInfo],
    root_pid: i32,
    server: Option<AgentServer>,
    codex_daemons: &HashSet<i32>,
) -> Option<Vec<Walked<'t>>> {
    let session_of: HashMap<i32, i32> = if server.is_some() {
        table.iter().map(|row| (row.pid, row.session_id)).collect()
    } else {
        HashMap::new()
    };
    let root = table.iter().find(|row| row.pid == root_pid)?;
    if root.session_id <= 0 {
        return None;
    }
    let mut children: HashMap<i32, Vec<&ProcessInfo>> = HashMap::new();
    for row in table {
        children.entry(row.ppid).or_default().push(row);
    }
    let mut visited: HashSet<i32> = HashSet::new();
    visited.insert(root_pid);
    let row_of: HashMap<i32, &ProcessInfo> = table.iter().map(|row| (row.pid, row)).collect();
    let mut identified_server: Option<i32> = None;
    let mut daemons: HashSet<i32> = HashSet::new();
    // Each queued row: its pid, the session its children are compared
    // against, and the daemon command it belongs to.
    let mut queue: VecDeque<(i32, i32, Option<i32>)> = VecDeque::new();
    queue.push_back((root_pid, root.session_id, None));
    let mut out = Vec::new();
    while let Some((pid, reference, parent_command)) = queue.pop_front() {
        let Some(kids) = children.get(&pid) else {
            continue;
        };
        for kid in kids {
            if !visited.insert(kid.pid) {
                continue;
            }
            let is_server = server.is_some_and(|server| {
                is_identified_agent_server(kid, reference, &session_of, server)
            });
            let parent = row_of.get(&pid).copied();
            let is_daemon = !is_server && has_process_daemon_shape(kid, parent);
            let is_named_daemon = is_daemon
                && identified_server == Some(pid)
                && server.is_some_and(|server| server.process_daemon_pid == Some(kid.pid));
            if is_server {
                identified_server = Some(kid.pid);
            }
            if is_daemon {
                daemons.insert(kid.pid);
            }
            // In its parent's session, below a daemon: one of the daemon's
            // commands, keyed by the daemon's direct child on its branch.
            let in_parent_session = kid.session_id > 0
                && parent.is_some_and(|parent| parent.session_id == kid.session_id);
            let daemon_command = if is_daemon || !in_parent_session {
                None
            } else if daemons.contains(&pid) {
                Some(kid.pid)
            } else {
                parent_command
            };
            let is_codex_daemon = codex_daemons.contains(&kid.pid) && kid.session_id > 0;
            let reference = if is_server
                || is_named_daemon
                || is_codex_daemon
                || is_nested_terminal_session(kid)
            {
                kid.session_id
            } else {
                reference
            };
            out.push(Walked {
                row: kid,
                reference,
                daemon_command,
            });
            queue.push_back((kid.pid, reference, daemon_command));
        }
    }
    Some(out)
}

/// The detached descendants of `root_pid` that the argv cross-check can actually
/// be carried by: the ones at a **session boundary** — a descendant in a
/// different POSIX session than `root_pid` whose *own parent* is in a different
/// session than it is (issue #862).
///
/// **This is the narrowing that makes the two-phase sample worth having, and
/// leaving it out was measured to matter.** `setsid()` creates a session; every
/// process below the caller then *inherits* it. Verified directly: a
/// `setsid bash -c 'sleep 40 & sleep 40 & wait'` reports its own session id and
/// both `sleep`s report that same id, neither of them a leader. So for a Claude
/// pane running a Bash-tool `cargo build`, [`detached_descendants`] is the
/// **whole build tree** — `cargo`, every `rustc`, every `ld` — and reading all
/// of their command lines would put the poll straight back to reading the
/// `mmap_lock` of exactly the processes that stalled it in the first place
/// (issue #862's episode had 13 `ld` processes wedged in `D` state). The
/// boundary set is the one `setsid`-ed shell per detached session instead.
///
/// **Why that is the right set rather than merely the small one.** The measured
/// Claude Bash-tool argv (`shell-snapshots/snapshot-…` plus `&& eval `) belongs
/// to the process that `setsid`-ed — the session's leader, which is exactly a
/// boundary process; `status/shell-activity/001`/`004` both assert that the real
/// detached child is its own session leader. Its descendants carry their own
/// command lines (`cargo`, `ld`), which is not where a shell-tool signature
/// lives, so reading them was waste rather than evidence. A shape carried by a
/// *non*-boundary process would need this widened, and none of the measured ones
/// is.
///
/// A descendant whose parent is absent from the table is treated as a boundary:
/// the walk only reaches a process through its parent, so this should not arise,
/// and including it is the direction that cannot lose a candidate.
///
/// `None` has [`detached_descendants`]'s meaning. The two sets are non-empty
/// together for any real process tree — `setsid` never *joins* an existing
/// session, so the shallowest detached descendant's parent is necessarily still
/// in the root's session and that edge is a boundary. The structural test in
/// [`descendant_shell_activity`] keeps using the wider set anyway, which means a
/// pane with **no** shapes never consults this function at all; note that it is
/// not a blanket guarantee for a pane that *does* have shapes, where an empty
/// boundary set alongside a non-empty detached set would read idle, exactly as a
/// cross-check that matches nothing does.
pub fn shell_tool_candidates(table: &[ProcessInfo], root_pid: i32) -> Option<Vec<i32>> {
    let session_of: HashMap<i32, i32> = table.iter().map(|row| (row.pid, row.session_id)).collect();
    Some(
        // The plain walk, never re-rooted at an agent's server: this set is
        // whose command lines get read, and the server's must be among them
        // for `qualifying_command_sessions_with_server` to recognise it.
        walk_with_reference_session(table, root_pid, None, &HashSet::new())?
            .into_iter()
            .filter(Walked::is_detached)
            .map(|walked| walked.row)
            .filter(|row| {
                session_of
                    .get(&row.ppid)
                    .is_none_or(|parent_session| *parent_session != row.session_id)
            })
            .map(|row| row.pid)
            .collect(),
    )
}

/// Every pid whose command line the second sampling phase must read, for a
/// sample taken on behalf of `roots` (issue #862) — the union of
/// [`shell_tool_candidates`] over every root, deduplicated and sorted.
///
/// Sorted so the `ps -p <list>` invocation built from it is deterministic, which
/// is what makes the argv phase testable against a fixed expected command line.
///
/// A root the table cannot answer for contributes nothing rather than aborting
/// the whole set: one exited pane must not cost every other pane its argv.
pub fn command_line_targets(table: &[ProcessInfo], roots: &[i32]) -> Vec<i32> {
    let mut wanted: Vec<i32> = roots
        .iter()
        .filter_map(|root| shell_tool_candidates(table, *root))
        .flatten()
        .collect();
    wanted.sort_unstable();
    wanted.dedup();
    wanted
}

/// Record the second phase's answers onto the table: every pid in `wanted` gets
/// [`CommandLine::Read`] if `resolved` carries one and [`CommandLine::Unavailable`]
/// if it does not (issue #862).
///
/// Rows outside `wanted` are left at [`CommandLine::NotSampled`], which is the
/// honest statement about them — nothing asked for their command line, so
/// nothing read it.
pub fn fill_command_lines(
    table: &mut [ProcessInfo],
    wanted: &[i32],
    resolved: &HashMap<i32, String>,
) {
    let wanted: HashSet<i32> = wanted.iter().copied().collect();
    for row in table.iter_mut() {
        if !wanted.contains(&row.pid) {
            continue;
        }
        row.command_line = match resolved.get(&row.pid) {
            Some(argv) => CommandLine::Read(argv.clone()),
            None => CommandLine::Unavailable,
        };
    }
}

/// Whether a `ps` TTY column names a real terminal. macOS prints `??` for a
/// process with no controlling terminal, Linux's procps prints `?`, and `-`
/// turns up in some `ps` implementations; anything else is a terminal name.
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn tty_field_names_a_terminal(tty: &str) -> bool {
    !matches!(tty, "" | "?" | "??" | "-")
}

/// Parse the output of `ps -A -w -w -o pid=,ppid=,tty=` into a table, resolving each
/// row's POSIX session id through `session_id_of`.
///
/// Lives here rather than in `unix.rs` because it is pure string work and is
/// worth unit-testing on every platform, `ps` being the one parsing surface
/// Route A trades a native dependency for. Unparseable lines are skipped rather
/// than failing the whole sample: one odd row must not blind the poll to the
/// rest of the machine.
///
/// `session_leader` is derived from the session id (`getsid(pid) == pid`)
/// rather than from `ps`'s STAT letters, which is both exact and one fewer
/// column of `ps` formatting to depend on.
///
/// **Every row comes back [`CommandLine::NotSampled`]** (issue #862): this phase
/// does not ask `ps` for the `args` column, so it has nothing to say about any
/// command line, and anything trailing the third column is ignored rather than
/// stored. The command lines the cross-check needs arrive from
/// [`parse_ps_command_lines`] via [`fill_command_lines`].
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn parse_ps_table(stdout: &str, session_id_of: &dyn Fn(i32) -> i32) -> Vec<ProcessInfo> {
    let mut rows = Vec::new();
    for line in stdout.lines() {
        let Some((pid, ppid, tty)) = split_ps_row(line) else {
            continue;
        };
        let session_id = session_id_of(pid);
        rows.push(ProcessInfo {
            pid,
            ppid,
            session_id,
            has_controlling_tty: tty_field_names_a_terminal(tty),
            session_leader: session_id > 0 && session_id == pid,
            command_line: CommandLine::NotSampled,
        });
    }
    rows
}

/// Parse the output of the argv phase's `ps -w -w -o pid=,args= -p <list>` into
/// `pid → command line` (issue #862).
///
/// The command line is **kept whole** — interior spaces, quotes and `&&`
/// included — because the [`ShellToolShape`] cross-check substring-matches
/// inside it and must never tokenise it. A pid the output does not mention is
/// simply absent from the map, which [`fill_command_lines`] records as
/// [`CommandLine::Unavailable`]; that is the normal way a process that exited
/// between the two phases shows up.
///
/// A row with a pid and no command line at all is kept as an empty string
/// rather than dropped: it is a genuine answer ("this process has no argv the
/// kernel will show us"), and it matches no shape, which is the correct reading.
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn parse_ps_command_lines(stdout: &str) -> HashMap<i32, String> {
    let mut out = HashMap::new();
    for line in stdout.lines() {
        let Some((pid, rest)) = next_token(line) else {
            continue;
        };
        let Ok(pid) = pid.parse::<i32>() else {
            continue;
        };
        out.insert(pid, rest.trim_start().to_string());
    }
    out
}

/// Split one bulk-phase `ps` row into `(pid, ppid, tty)`. All three columns are
/// whitespace-free tokens; anything after them is ignored, since this phase
/// asks for no fourth column (issue #862).
fn split_ps_row(line: &str) -> Option<(i32, i32, &str)> {
    let (pid, rest) = next_token(line)?;
    let (ppid, rest) = next_token(rest)?;
    let (tty, _rest) = next_token(rest)?;
    Some((pid.parse().ok()?, ppid.parse().ok()?, tty))
}

fn next_token(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    if s.is_empty() {
        return None;
    }
    Some(match s.find(char::is_whitespace) {
        Some(end) => (&s[..end], &s[end..]),
        None => (s, ""),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pid: i32, ppid: i32, session_id: i32, argv: &str) -> ProcessInfo {
        ProcessInfo {
            pid,
            ppid,
            session_id,
            has_controlling_tty: true,
            session_leader: session_id == pid,
            command_line: CommandLine::Read(argv.to_string()),
        }
    }

    /// PRD #386 M2, Open Question 2 — the argv cross-check is a *secondary*
    /// confirmation, so a candidate that is structurally busy must still be
    /// vetoed when a shape is supplied and does not match, and admitted when it
    /// does. `tests/shell_activity.rs` (`status/shell-activity/003`) pins the
    /// structural half with the cross-check disabled; this pins the half that
    /// switches on.
    #[test]
    fn the_argv_cross_check_vetoes_a_structurally_busy_descendant_that_does_not_match() {
        let table = vec![
            row(100, 1, 100, "claude --model opus"),
            row(200, 100, 250, "some-unmeasured-detached-thing"),
        ];
        assert_eq!(
            descendant_shell_activity(&table, 100, &[]),
            Some(true),
            "with no shapes the structural test alone must classify the detached descendant as busy"
        );
        assert_eq!(
            descendant_shell_activity(&table, 100, &[CLAUDE_BASH_TOOL_SHAPE]),
            Some(false),
            "a supplied shape the descendant does not carry must veto the structural match"
        );
    }

    /// Issue #1493: `dot-agent-deck wrap` runs the agent it hosts on a
    /// pseudo-terminal of its own, so the wrapped agent leads a session and owns
    /// a terminal. That nested terminal must not read as a detached command —
    /// it did, and pinned every wrapped Codex card at `Working` — while a
    /// command the wrapped agent detaches off ITS terminal still reads busy, and
    /// so does a detached command beside the wrapper (the control).
    #[test]
    fn a_nested_terminal_session_is_not_busy_but_what_it_detaches_is() {
        let no_tty = |row: ProcessInfo| ProcessInfo {
            has_controlling_tty: false,
            ..row
        };
        // The pane's child is the wrapper; its child is the wrapped agent, in a
        // session of its own on the wrapper's inner pty; the agent's helpers
        // share the agent's session.
        let wrapped = vec![
            row(100, 1, 100, "dot-agent-deck wrap --agent codex -- codex"),
            row(200, 100, 200, "codex"),
            row(201, 200, 200, "codex mcp-helper"),
        ];
        assert_eq!(detached_descendants(&wrapped, 100), Some(vec![]));
        assert_eq!(descendant_shell_activity(&wrapped, 100, &[]), Some(false));
        assert_eq!(shell_tool_candidates(&wrapped, 100), Some(vec![]));

        // The wrapped agent detaches a tool command off its terminal: busy.
        let mut tool_running = wrapped.clone();
        tool_running.push(no_tty(row(300, 200, 300, "/bin/bash -lc ls")));
        tool_running.push(no_tty(row(301, 300, 300, "ls")));
        assert_eq!(
            detached_descendants(&tool_running, 100),
            Some(vec![300, 301])
        );
        assert_eq!(
            descendant_shell_activity(&tool_running, 100, &[]),
            Some(true)
        );
        assert_eq!(shell_tool_candidates(&tool_running, 100), Some(vec![300]));

        // Control: the same session leader WITHOUT a terminal is exactly the
        // measured detached shell-tool shape, and stays busy.
        let detached = vec![
            row(100, 1, 100, "claude"),
            no_tty(row(200, 100, 200, "/bin/zsh -c eval ls")),
        ];
        assert_eq!(descendant_shell_activity(&detached, 100, &[]), Some(true));
    }

    /// The two measured Claude Bash-tool variants: the usual one carrying the
    /// shell-snapshot `source` prologue, and the no-snapshot one where that
    /// segment is absent from the command string entirely.
    #[test]
    fn the_claude_shape_matches_both_measured_bash_tool_variants() {
        let with_snapshot = "/bin/zsh -c source /Users/x/.claude/shell-snapshots/snapshot-zsh-1785985362201-zal44i.sh 2>/dev/null || true && eval 'ping -c 200 127.0.0.1'";
        let without_snapshot = "/bin/zsh -c -l { \\builtin unalias -- 'unsetenv'; } >/dev/null 2>&1 || true && eval 'ping -c 200 127.0.0.1'";
        assert!(CLAUDE_BASH_TOOL_SHAPE.matches(with_snapshot));
        assert!(CLAUDE_BASH_TOOL_SHAPE.matches(without_snapshot));
        assert!(!CLAUDE_BASH_TOOL_SHAPE.matches("npm exec @upstash/context7-mcp"));
        assert!(
            !CLAUDE_BASH_TOOL_SHAPE.matches(""),
            "an empty command line must never match — the cross-check has to be evidence"
        );
    }

    /// `None` is not `Some(false)`: a pid the table does not contain, or one
    /// whose own session id could not be read, means "no answer", so the caller
    /// can leave the pane's status alone instead of asserting it is idle.
    #[test]
    fn an_unanswerable_table_reports_none_rather_than_idle() {
        let table = vec![row(100, 1, 100, "claude")];
        assert_eq!(descendant_shell_activity(&table, 999, &[]), None);

        let unreadable = vec![ProcessInfo {
            session_id: -1,
            ..row(100, 1, 100, "claude")
        }];
        assert_eq!(descendant_shell_activity(&unreadable, 100, &[]), None);
    }

    /// A descendant whose own session id could not be read is unclassifiable,
    /// not "in a different session" — otherwise a process exiting during the
    /// sample would read as a false `Working`.
    #[test]
    fn a_descendant_with_an_unreadable_session_id_is_not_counted_as_busy() {
        let table = vec![
            row(100, 1, 100, "claude"),
            ProcessInfo {
                session_id: -1,
                ..row(200, 100, 200, "gone-during-the-sample")
            },
        ];
        assert_eq!(descendant_shell_activity(&table, 100, &[]), Some(false));
    }

    /// Route A's bulk parsing surface: three whitespace-free columns, with
    /// `??`/`?` recognised as "no controlling terminal" on macOS/Linux
    /// respectively and `session_leader` derived from the session id. Issue #862
    /// removed the fourth column, so anything trailing the tty is ignored rather
    /// than stored, and every row reports `NotSampled`.
    #[test]
    fn parse_ps_table_reads_the_three_columns_and_samples_no_command_line() {
        let stdout = concat!(
            "  100     1 ttys014\n",
            " 200   100 ??\n",
            "  300     1 ?\n",
            // A stray trailing column must not become a command line: the bulk
            // phase asked for none, so recording one would let a `Read` value
            // appear for a process nothing wanted an argv for.
            "  400     1 ttys014  claude --model opus\n",
            "not a process row\n",
            "\n",
        );
        let rows = parse_ps_table(stdout, &|pid| if pid == 200 { 200 } else { 100 });
        assert_eq!(rows.len(), 4, "{rows:#?}");

        assert_eq!(rows[0].pid, 100);
        assert_eq!(rows[0].ppid, 1);
        assert!(rows[0].has_controlling_tty);
        assert!(rows[0].session_leader, "getsid(100) == 100");

        assert!(!rows[1].has_controlling_tty, "macOS prints ?? for no ctty");
        assert!(rows[1].session_leader, "getsid(200) == 200");

        assert!(!rows[2].has_controlling_tty, "Linux prints ? for no ctty");
        assert!(!rows[2].session_leader, "getsid(300) == 100 != 300");

        assert_eq!(rows[3].pid, 400);
        for r in &rows {
            assert_eq!(
                r.command_line,
                CommandLine::NotSampled,
                "the bulk phase reads no command line at all: {r:#?}"
            );
        }
    }

    /// A row with nothing after the tty column must still be kept: the
    /// descendant walk needs its `pid`/`ppid` edge, and the bulk phase asks for
    /// no fourth column anyway.
    #[test]
    fn parse_ps_table_keeps_a_row_with_nothing_after_the_tty_column() {
        let rows = parse_ps_table("  42     1 ??\n", &|_| 42);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].pid, 42);
        assert_eq!(rows[0].ppid, 1);
        assert_eq!(rows[0].command_line, CommandLine::NotSampled);
    }

    /// Issue #862, the argv phase's parsing surface: `pid` then the whole
    /// command line, interior double spaces and quotes intact, with a pid the
    /// output never mentions simply absent from the map.
    #[test]
    fn parse_ps_command_lines_keeps_each_command_line_whole() {
        let stdout = concat!(
            " 200 /bin/zsh -c source a/shell-snapshots/snapshot-zsh-1.sh && eval 'x  y'\n",
            "  42\n",
            "not a row\n",
            "\n",
        );
        let map = parse_ps_command_lines(stdout);
        assert_eq!(map.len(), 2, "{map:#?}");
        assert_eq!(
            map[&200], "/bin/zsh -c source a/shell-snapshots/snapshot-zsh-1.sh && eval 'x  y'",
            "the command line must survive whole, interior double spaces included"
        );
        assert!(CLAUDE_BASH_TOOL_SHAPE.matches(&map[&200]));
        assert_eq!(
            map[&42], "",
            "a pid with no argv is a real answer, not a missing one"
        );
        assert!(!map.contains_key(&999));
    }

    /// Issue #862 — the invariant the two-phase sample rests on: the set of pids
    /// whose command line the sampler reads is EXACTLY the set the classifier
    /// consults, because both are `shell_tool_candidates`. Asserted directly, so
    /// a future change that widens one without the other fails here rather than
    /// silently suppressing a pane's signal.
    #[test]
    fn command_line_targets_are_exactly_the_shell_tool_candidates() {
        let table = vec![
            // Two panes' shells, each with an in-session child (an MCP server
            // shape) and a detached one (a Bash-tool shape).
            row(100, 1, 100, "claude --model opus"),
            row(101, 100, 100, "npm exec @upstash/context7-mcp"),
            row(102, 100, 5102, "detached under pane one"),
            row(200, 1, 200, "claude --model opus"),
            row(201, 200, 200, "caffeinate -i -t 300"),
            row(202, 200, 5202, "detached under pane two"),
            // An unrelated process on the machine, in its own session. Not a
            // descendant of either root, so no phase may ever read its argv —
            // this is the whole point of the change.
            row(900, 1, 900, "some unrelated wedged linker"),
        ];
        assert_eq!(shell_tool_candidates(&table, 100).unwrap(), vec![102]);
        assert_eq!(shell_tool_candidates(&table, 200).unwrap(), vec![202]);
        assert_eq!(command_line_targets(&table, &[100, 200]), vec![102, 202]);
        assert_eq!(
            command_line_targets(&table, &[]),
            Vec::<i32>::new(),
            "no roots means no argv read at all"
        );
        // A root the table cannot answer for costs the others nothing.
        assert_eq!(command_line_targets(&table, &[100, 4242]), vec![102]);
    }

    /// Issue #862 — the narrowing that makes the two-phase sample worth having.
    /// `setsid()` creates a session and everything below the caller inherits it,
    /// so a Bash-tool call that runs a build has the WHOLE build tree in a
    /// different session than the agent. `detached_descendants` reports all of
    /// it (the structural test wants that — any one of them means busy), but the
    /// argv cross-check must only ever read the one process at the session
    /// boundary, because reading the rest would put the poll back to touching
    /// the `mmap_lock` of exactly the `ld` processes issue #862 is about.
    #[test]
    fn shell_tool_candidates_stop_at_the_session_boundary() {
        const AGENT: i32 = 100;
        const AGENT_SID: i32 = 100;
        const TOOL_SID: i32 = 5000;
        let table = vec![
            row(AGENT, 1, AGENT_SID, "claude --model opus"),
            // An in-session child, as every measured MCP server was.
            row(101, AGENT, AGENT_SID, "npm exec @upstash/context7-mcp"),
            // The `setsid`-ed Bash-tool shell: the boundary, and the only
            // process that carries the measured shape.
            row(
                200,
                AGENT,
                TOOL_SID,
                "/bin/zsh -c source x/shell-snapshots/snapshot-z.sh && eval 'cargo build'",
            ),
            // Its build tree. All in TOOL_SID — inherited, not created — so all
            // are detached relative to the agent and NONE is a boundary.
            row(201, 200, TOOL_SID, "cargo build"),
            row(202, 201, TOOL_SID, "rustc --crate-name a"),
            row(203, 202, TOOL_SID, "ld -z relro -o a"),
        ];

        assert_eq!(
            detached_descendants(&table, AGENT).unwrap(),
            vec![200, 201, 202, 203],
            "the structural test sees the whole detached subtree, and should: any one \
             of these existing means the pane is busy"
        );
        assert_eq!(
            shell_tool_candidates(&table, AGENT).unwrap(),
            vec![200],
            "but only the process at the session boundary can carry a shell-tool shape, \
             so it is the only one whose command line is ever read — reading `cargo`, \
             `rustc` and `ld` would be both useless and the whole cost issue #862 removed"
        );
        assert_eq!(
            command_line_targets(&table, &[AGENT]),
            vec![200],
            "and the sampler asks for exactly that one"
        );
        // The outcome is unchanged by the narrowing: the shape is on the
        // boundary process, so the cross-check still finds it.
        assert_eq!(
            descendant_shell_activity(&table, AGENT, &[CLAUDE_BASH_TOOL_SHAPE]),
            Some(true)
        );

        // A process that `setsid`s itself DEEP inside the tree is a boundary of
        // its own and stays a candidate — that is PRD #386's false-positive
        // risk, and this narrowing must not hide it.
        let mut nested = table.clone();
        nested.push(row(300, 202, 9000, "something that detached itself"));
        assert_eq!(
            shell_tool_candidates(&nested, AGENT).unwrap(),
            vec![200, 300],
            "a process that starts its own session deep inside the tree is a boundary of \
             its own, so the narrowing cannot hide PRD #386's false-positive risk"
        );
    }

    /// Issue #862 — a detached descendant whose command line was never sampled
    /// must NOT be read as busy. The cross-check is evidence; inventing a match
    /// from a command line nobody read would pin the pane at `Working` forever,
    /// which the PRD calls worse than the stale `Idle` it replaces.
    #[test]
    fn a_detached_descendant_with_no_sampled_command_line_is_not_busy() {
        let mut table = vec![
            row(100, 1, 100, "claude --model opus"),
            row(200, 100, 250, "the bash-tool child"),
        ];
        table[1].command_line = CommandLine::NotSampled;
        assert_eq!(
            descendant_shell_activity(&table, 100, &[CLAUDE_BASH_TOOL_SHAPE]),
            Some(false)
        );
        table[1].command_line = CommandLine::Unavailable;
        assert_eq!(
            descendant_shell_activity(&table, 100, &[CLAUDE_BASH_TOOL_SHAPE]),
            Some(false),
            "a process that exited between the two phases is not running anything"
        );
        // The structural test alone is unaffected: it reads no command line, so
        // a pane whose agent kind was never measured costs no argv read and is
        // still classified.
        assert_eq!(descendant_shell_activity(&table, 100, &[]), Some(true));
    }

    /// A command that has ended is not running, in a pane with no measured
    /// shapes too: one exited and unreaped, one reaped that the sample read no
    /// live command line of, and one whose child is gone as well. A session with
    /// a process that still runs, cannot be probed, or ran at both reads counts.
    #[test]
    fn a_session_that_ended_during_the_sample_is_not_a_command() {
        let mut table = vec![
            row(100, 1, 100, "codex"),
            row(200, 100, 200, "git status"),
            row(300, 100, 300, "bash -c build"),
            row(301, 300, 300, "cc"),
        ];
        table[1].command_line = CommandLine::Unavailable;
        table[2].command_line = CommandLine::Read("[bash] <defunct>".into());
        table[3].command_line = CommandLine::NotSampled;
        // A detached command has no terminal; a session leader that has one is
        // a nested terminal, which the walk does not count.
        for command in &mut table[1..] {
            command.has_controlling_tty = false;
        }
        let sessions = || {
            let mut sessions =
                command_sessions_in_pane(&table, 100, &[], None, None, &HashSet::new())
                    .expect("the agent is in the table");
            assert_eq!(sessions.sessions, HashSet::from([200, 300]));
            sessions.same_command.insert(300, 200);
            sessions
        };
        use crate::platform::proc::ProcessProbe::{self, Absent, Exited, Started, Unknown};
        let left = |table: &[ProcessInfo], probes: [ProcessProbe; 3]| {
            sessions().without_ended(table, |pid| match pid {
                200 => probes[0],
                300 => probes[1],
                _ => probes[2],
            })
        };
        let only = |session| CommandSessions::from(HashSet::from([session]));
        assert_eq!(left(&table, [Started(1); 3]), sessions());
        assert_eq!(left(&table, [Unknown; 3]), sessions());
        assert_eq!(left(&table, [Absent, Started(1), Started(1)]), only(300));
        assert_eq!(left(&table, [Absent, Exited, Started(1)]), only(300));
        for leader in [Absent, Exited] {
            for child in [Absent, Exited] {
                let none = left(&table, [Exited, leader, child]);
                assert_eq!(none, CommandSessions::default(), "{leader:?} {child:?}");
            }
        }
        let mut read = table.clone();
        read[1].command_line = CommandLine::Read("git status".into());
        assert_eq!(left(&read, [Absent; 3]), only(200), "it ran at both reads");
        assert_eq!(left(&read, [Exited; 3]), CommandSessions::default());
    }

    /// Issue #862 — `fill_command_lines` records the argv phase's answers on the
    /// wanted pids only, distinguishing "read it" from "wanted it and it was
    /// gone", and leaves every other row's `NotSampled` untouched.
    #[test]
    fn fill_command_lines_marks_wanted_rows_and_leaves_the_rest_not_sampled() {
        let mut table = vec![
            row(100, 1, 100, "claude"),
            row(102, 100, 5102, "placeholder"),
            row(900, 1, 900, "unrelated"),
        ];
        for r in table.iter_mut() {
            r.command_line = CommandLine::NotSampled;
        }
        let resolved = HashMap::from([(102, "the real bash child".to_string())]);
        fill_command_lines(&mut table, &[102, 103], &resolved);
        assert_eq!(
            table[1].command_line,
            CommandLine::Read("the real bash child".to_string())
        );
        assert_eq!(table[0].command_line, CommandLine::NotSampled);
        assert_eq!(
            table[2].command_line,
            CommandLine::NotSampled,
            "an unrelated process's command line is never read, at either phase"
        );

        // A wanted pid the argv phase could not answer for.
        let mut table = vec![row(102, 100, 5102, "placeholder")];
        table[0].command_line = CommandLine::NotSampled;
        fill_command_lines(&mut table, &[102], &HashMap::new());
        assert_eq!(table[0].command_line, CommandLine::Unavailable);
    }
}
