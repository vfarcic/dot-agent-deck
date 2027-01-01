//! PRD #2050: how the OpenCode in a deck pane actually runs, read from the
//! pane's process tree, and the card notice ([`crate::agent_notice`]) for a way
//! the deck cannot fully support.
//!
//! Why the process tree: the deck starts a command it can see into with
//! `--standalone` ([`crate::opencode_version::with_standalone`]), but a wrapper
//! (`devbox run oc-big`, a script) hides which OpenCode runs and how. What runs
//! is visible from outside, in the same shape for the full TUI and for
//! `opencode mini` (which loads no TUI plugin, so nothing inside OpenCode
//! could report it there). Measured on OpenCode 2.2.5, with each started
//! through a wrapper script on a terminal:
//!
//! - **standalone** (`--standalone`, or the service disabled with `opencode
//!   service set disabled true`): the client (`opencode`, `opencode mini`) has
//!   a child `opencode serve --stdio --port 0`, its private server, within
//!   about half a second of starting;
//! - **shared service**: the client has no such child. The first client on the
//!   machine has the detached `opencode serve --service` it started as a child
//!   until that client exits; a later one has no OpenCode child at all.
//!
//! On OpenCode 1.x the plugins run inside the client, so the test is never
//! applied to a 1.x client.
//!
//! Windows (PRD #2828): OpenCode 2.2.7's program starts both servers there with
//! the code it uses everywhere else, its own program with `serve --stdio
//! --port 0` or `serve --service`, read from its bundled source and not seen
//! running. The deck's launch shim is an `opencode.exe` too there, the parent
//! of the real one, so [`sample`] leaves it out.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::agent_notice::{AgentNotice, OPENCODE_SUPPORTED_FLOOR};
use crate::opencode_version::{Major, Version};

/// How often the daemon looks at OpenCode panes' process trees.
pub const POLL_INTERVAL: Duration = Duration::from_secs(5);

/// How long an OpenCode 2 client must have been seen without a private server
/// before its card says it is on the shared service. The private server was
/// measured to appear within about half a second; the margin covers a loaded
/// machine.
pub const SHARED_GRACE: Duration = Duration::from_secs(10);

/// How long an OpenCode client must have been seen with no sign of the deck's
/// plugin before its card says the integration is not working. The plugin
/// arms the deck's message receiver as it loads (the TUI plugin in the full
/// TUI, the server plugin under `mini`), within seconds of OpenCode starting,
/// and keeps it armed while OpenCode runs, idle or not.
pub const SILENT_GRACE: Duration = Duration::from_secs(45);

/// Issue #2441: the first OpenCode version whose private server runs the
/// shell tool's commands under a process daemon (`opencode-pty daemon`, its
/// direct child in a session of its own). Measured: 2.3.2 has it, 2.2.7 runs
/// each command as the server's direct child instead; the 2.3.0 release notes
/// already describe shell commands running through the process daemon.
pub const PROCESS_DAEMON_FLOOR: Version = (2, 3, 0);

/// One process, as much of it as the sample read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcRow {
    pub pid: i32,
    pub ppid: i32,
    /// The executable it runs, when it could be read.
    pub exe: Option<PathBuf>,
    /// Its arguments, read only for an OpenCode process.
    pub argv: Option<Vec<String>>,
}

/// The OpenCode client a pane runs: its process, its binary, and its private
/// server, if it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Client {
    pub pid: i32,
    pub exe: Option<PathBuf>,
    /// The pid of its private server: the first (breadth first) direct child
    /// that is an OpenCode `serve --stdio` ([`private_server`]). `None` when
    /// it has none.
    pub private_server: Option<i32>,
    /// Issue #2441: the pid of its private server's process daemon: the
    /// first (breadth first) direct child of the private server that runs
    /// OpenCode's `opencode-pty` executable as `daemon` ([`process_daemon`]).
    /// `None` when it has none, or has no private server.
    pub process_daemon: Option<i32>,
}

/// OpenCode subcommands that are not an agent session (1.x and 2.x `--help`).
/// A client running one of them is not the pane's agent.
const NOT_A_SESSION: &[&str] = &[
    "serve",
    "web",
    "acp",
    "api",
    "debug",
    "auth",
    "mcp",
    "plugin",
    "models",
    "stats",
    "service",
    "reload",
    "pair",
    "upgrade",
    "update",
    "uninstall",
    "providers",
    "agent",
    "export",
    "import",
    "github",
    "generate",
    "completion",
];

/// Whether `name` (a file name) names an OpenCode binary: `opencode`,
/// `opencode2`, `opencode.exe`, `opencode-1.18.35`
/// ([`crate::opencode_version::opencode_name`]).
pub fn opencode_name(name: &str) -> bool {
    crate::opencode_version::opencode_name(name)
}

fn file_name(path: &Path) -> Option<&str> {
    path.file_name()?.to_str()
}

/// Whether `exe`, a process's executable as the system reports it, is an
/// OpenCode binary ([`opencode_name`]). On Linux the link of a process whose
/// binary was replaced in place since it started (`opencode upgrade`,
/// OpenCode's own update, a reinstall) reads `…/opencode (deleted)`; that
/// suffix is not part of the file's name, so it is dropped before matching,
/// as `is_shell` in `src/daemon.rs` does.
pub fn exe_is_opencode(exe: &Path) -> bool {
    file_name(exe)
        .is_some_and(|name| opencode_name(name.strip_suffix(" (deleted)").unwrap_or(name)))
}

/// Whether `row` runs an OpenCode binary: by its executable
/// ([`exe_is_opencode`]), or by its first argument when the executable could
/// not be read.
pub fn is_opencode(row: &ProcRow) -> bool {
    match &row.exe {
        Some(exe) => exe_is_opencode(exe),
        None => row
            .argv
            .as_ref()
            .and_then(|argv| argv.first())
            .and_then(|first| file_name(Path::new(first)))
            .is_some_and(opencode_name),
    }
}

/// The OpenCode subcommand `row` runs, if its arguments say one: the first
/// word after the program that is not a flag or a flag's value, since flags
/// may come first (`opencode --auto mini`).
fn subcommand(row: &ProcRow) -> Option<&str> {
    let args = row.argv.as_ref()?.get(1..)?;
    crate::opencode_version::first_positional(args).map(|n| args[n].as_str())
}

/// Whether `argv` (a process's arguments, program first) carries `serve` and
/// `--stdio` as words after the program: an OpenCode private server's
/// arguments (`serve --stdio --port 0`, measured on 2.2.5). Matched as words
/// anywhere, not by position, so a program path that `ps` split on its
/// spaces (macOS) does not hide them.
pub fn serves_stdio(argv: &[String]) -> bool {
    let args = argv.get(1..).unwrap_or_default();
    args.iter().any(|a| a == "serve") && args.iter().any(|a| a == "--stdio")
}

/// Whether `row` is an OpenCode private server (`serve --stdio`).
fn private_server(row: &ProcRow) -> bool {
    is_opencode(row) && row.argv.as_deref().is_some_and(serves_stdio)
}

/// Issue #2441: whether `exe`, a process's executable as the system reports
/// it, is OpenCode's process daemon
/// ([`crate::platform::proc::OPENCODE_PROCESS_DAEMON`]; measured on 2.3.2 as
/// `~/.cache/opencode/bin/opencode-pty/<ver>/opencode-pty`), with the
/// `(deleted)` suffix of a binary replaced in place dropped as
/// [`exe_is_opencode`] does.
pub fn exe_is_process_daemon(exe: &Path) -> bool {
    file_name(exe).is_some_and(|name| {
        let name = name.strip_suffix(" (deleted)").unwrap_or(name);
        name.strip_suffix(".exe").unwrap_or(name) == crate::platform::proc::OPENCODE_PROCESS_DAEMON
    })
}

/// Issue #2441: whether `row` is OpenCode's process daemon, by its executable
/// ([`exe_is_process_daemon`], never by its arguments alone) and its
/// subcommand, `daemon`, the first word after the program (measured on
/// 2.3.2: `opencode-pty daemon --runtime-dir <dir> --name <uuid>`).
fn process_daemon(row: &ProcRow) -> bool {
    row.exe.as_deref().is_some_and(exe_is_process_daemon)
        && row
            .argv
            .as_deref()
            .and_then(|argv| argv.get(1))
            .is_some_and(|word| word == "daemon")
}

/// Whether process `pid`'s stdin and stdout are both sockets. An OpenCode 2
/// private server's are, a socketpair with its client (measured on 2.2.5).
/// This is a heuristic, not a binding: a process a tool starts can have
/// sockets on both descriptors too (measured in audit N5 under the Bun
/// runtimes embedded in 2.2.5 and 1.19.5: a child started by `Bun.spawn` or
/// `node:child_process.spawn` with `"pipe"` stdio has a socket on stdin and on
/// stdout alike), so a tool's child passes it without any redirect. On 2.x
/// what keeps a tool's process from passing for the client's server is that
/// tools run under the private server (measured), so their processes resolve
/// to it; on 1.x, where tools run in the client, this check is all there is
/// (audit D1's accepted scope). Read from `/proc`; `false` when either cannot
/// be read.
#[cfg(target_os = "linux")]
pub fn stdio_is_sockets(pid: u32) -> bool {
    [0, 1].iter().all(|fd| {
        std::fs::read_link(format!("/proc/{pid}/fd/{fd}"))
            .is_ok_and(|target| target.to_string_lossy().starts_with("socket:"))
    })
}

/// Off Linux there is no `/proc` to read a process's descriptors from, so
/// this is not checked: always `true`.
#[cfg(not(target_os = "linux"))]
pub fn stdio_is_sockets(_pid: u32) -> bool {
    true
}

/// Whether process `pid` of this machine is an OpenCode 2 private server: an
/// OpenCode executable run as `serve … --stdio`, on sockets.
pub fn is_private_server(pid: u32) -> bool {
    crate::platform::proc::executable_of(pid).is_some_and(|exe| exe_is_opencode(&exe))
        && arguments_of(pid).is_some_and(|argv| serves_stdio(&argv))
        && stdio_is_sockets(pid)
}

/// `root` and every process below it in `rows`, breadth first, each once.
pub fn subtree(rows: &[ProcRow], root: i32) -> Vec<&ProcRow> {
    let mut children: HashMap<i32, Vec<&ProcRow>> = HashMap::new();
    for row in rows {
        children.entry(row.ppid).or_default().push(row);
    }
    let mut out: Vec<&ProcRow> = rows.iter().filter(|r| r.pid == root).collect();
    let mut seen: HashSet<i32> = HashSet::from([root]);
    let mut queue = VecDeque::from([root]);
    while let Some(pid) = queue.pop_front() {
        for kid in children.get(&pid).into_iter().flatten() {
            if seen.insert(kid.pid) {
                out.push(kid);
                queue.push_back(kid.pid);
            }
        }
    }
    out
}

/// The OpenCode session client in the pane rooted at `root`: the first
/// OpenCode process (breadth first) whose parent is not an OpenCode process
/// and whose subcommand is a session's. `None` when the pane runs none.
pub fn find_client(rows: &[ProcRow], root: i32) -> Option<Client> {
    let tree = subtree(rows, root);
    let opencode_pids: HashSet<i32> = tree
        .iter()
        .filter(|r| is_opencode(r))
        .map(|r| r.pid)
        .collect();
    let client = tree.iter().find(|row| {
        is_opencode(row)
            && !opencode_pids.contains(&row.ppid)
            && !subcommand(row).is_some_and(|sub| NOT_A_SESSION.contains(&sub))
    })?;
    let server = tree
        .iter()
        .find(|row| row.ppid == client.pid && private_server(row))
        .map(|row| row.pid);
    Some(Client {
        pid: client.pid,
        exe: client.exe.clone(),
        private_server: server,
        process_daemon: server.and_then(|server| {
            tree.iter()
                .find(|row| row.ppid == server && process_daemon(row))
                .map(|row| row.pid)
        }),
    })
}

/// The notice an OpenCode client's card carries, or `None` when the deck
/// supports how it runs (or it is too early to tell).
///
/// - `version`: what the client's binary reported, `None` when unknown.
/// - `seen_for`: how long the deck has been seeing this client.
/// - `reporting`: the deck's plugin has shown it runs for this agent (a hook
///   event from it, or its message receiver armed).
///
/// An unsupported version is said at once; the shared service after
/// [`SHARED_GRACE`]; a silent plugin after [`SILENT_GRACE`], and never while
/// one of the other two applies, since they explain the silence. A silent
/// plugin whose OpenCode's version is unknown and that has no private server
/// may be an OpenCode 2 on the shared service, so its notice names both
/// remedies ([`AgentNotice::opencode_not_reporting_maybe_shared`], review F2);
/// a known 1.x, or a client with a private server (which only a standalone
/// OpenCode 2 has), gets the install remedy alone.
pub fn notice_for(
    client: &Client,
    version: Option<Version>,
    seen_for: Duration,
    reporting: bool,
) -> Option<AgentNotice> {
    if let Some(v) = version
        && v < OPENCODE_SUPPORTED_FLOOR
    {
        return Some(AgentNotice::opencode_unsupported_version(v));
    }
    if version.map(Major::of) == Some(Major::V2) && client.private_server.is_none() {
        return (seen_for >= SHARED_GRACE).then(AgentNotice::opencode_shared_service);
    }
    if reporting || seen_for < SILENT_GRACE {
        return None;
    }
    Some(if version.is_none() && client.private_server.is_none() {
        AgentNotice::opencode_not_reporting_maybe_shared()
    } else {
        AgentNotice::opencode_not_reporting()
    })
}

/// One sample of the processes below `roots`: the whole process table's
/// pids and parents, the executable of each process below a root, and the
/// arguments of each of those that is an OpenCode binary — so a pane's build
/// tools never have their arguments read. Blocking; `None` when the table
/// cannot be read on this platform.
pub fn sample(roots: &[i32]) -> Option<Vec<ProcRow>> {
    let mut rows: Vec<ProcRow> = parents()?
        .into_iter()
        .map(|(pid, ppid)| ProcRow {
            pid,
            ppid,
            exe: None,
            argv: None,
        })
        .collect();
    let mut below: HashSet<i32> = HashSet::new();
    for root in roots {
        below.extend(subtree(&rows, *root).iter().map(|r| r.pid));
    }
    for row in rows.iter_mut().filter(|r| below.contains(&r.pid)) {
        let Ok(pid) = u32::try_from(row.pid) else {
            continue;
        };
        row.exe = crate::platform::proc::executable_of(pid).filter(|exe| {
            !(exe_is_opencode(exe) && crate::telemetry::shim::waits_for_an_agent(exe))
        });
        if row
            .exe
            .as_deref()
            .is_some_and(|exe| exe_is_opencode(exe) || exe_is_process_daemon(exe))
        {
            row.argv = arguments_of(pid);
        }
    }
    Some(rows)
}

/// Every process and its parent.
#[cfg(unix)]
fn parents() -> Option<Vec<(i32, i32)>> {
    let table = crate::platform::proc::process_table(&[])?;
    Some(table.iter().map(|info| (info.pid, info.ppid)).collect())
}

/// Every process and its parent. Not `process_table`, which answers `None` on
/// Windows because it also tells sessions apart.
#[cfg(windows)]
fn parents() -> Option<Vec<(i32, i32)>> {
    crate::platform::proc::process_parents()
}

/// Process `pid`'s arguments.
#[cfg(target_os = "linux")]
pub(crate) fn arguments_of(pid: u32) -> Option<Vec<String>> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let argv: Vec<String> = raw
        .split(|b| *b == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect();
    (!argv.is_empty()).then_some(argv)
}

/// Process `pid`'s arguments, split on whitespace (`ps` joins them), which is
/// enough for the words this module looks for, matched as words
/// ([`serves_stdio`]). The `ps` runs off the async executor
/// ([`crate::inbox_hub::off_the_executor`]): the daemon's receiver admission
/// reaches it from a connection handler. Untested here: no macOS host.
#[cfg(all(unix, not(target_os = "linux")))]
pub(crate) fn arguments_of(pid: u32) -> Option<Vec<String>> {
    let out = crate::inbox_hub::off_the_executor(|| {
        std::process::Command::new("ps")
            .args(["-o", "args=", "-p", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
    })
    .ok()?;
    let argv: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .map(str::to_string)
        .collect();
    (!argv.is_empty()).then_some(argv)
}

/// Process `pid`'s arguments.
#[cfg(windows)]
pub(crate) fn arguments_of(pid: u32) -> Option<Vec<String>> {
    crate::platform::proc::command_line_of(pid)
}

/// One OpenCode agent the daemon watches: its pane, its registry id, the
/// pid its process tree hangs from, the version the spawn-time probe read
/// from the binary its command names directly (`None` for a wrapper), and
/// whether that spawn probed at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watched {
    pub pane_id: String,
    pub agent_id: String,
    pub root_pid: i32,
    pub spawn_version: Option<Version>,
    pub spawn_probe: SpawnProbe,
}

/// Issue #2445: whether an agent's spawn asked its OpenCode `--version`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnProbe {
    /// The spawn knew it started OpenCode (a declared type, or a command
    /// whose basename names it) and probed then.
    Done,
    /// The spawn did not know: an undeclared wrapper (`devbox run oc`, a
    /// script) whose own hooks revealed OpenCode later. The `opencode` the
    /// PATH the deck handed the pane resolves to (`path`, `None` when it
    /// handed none) is owed the probe a wrapper spawn gets
    /// ([`probe_owed`]), or no client's version would ever be known and its
    /// private server would count as a background command for the pane's
    /// life.
    Owed { path: Option<std::ffi::OsString> },
}

/// Issue #2445: for every watched agent whose spawn did not probe
/// ([`SpawnProbe::Owed`]), ask the `opencode` its pane's PATH resolves to,
/// else the one `daemon_path` resolves to, `--version` through `detect`,
/// exactly as a wrapper's spawn does
/// ([`crate::opencode_version::probe_path_opencode_with`]), once per distinct
/// PATH. In production `detect` is [`crate::opencode_version::detect`], which
/// records the answer by file identity and reuses it while the file is
/// unchanged and the answer is cached, asking again a minute after a probe
/// that did not complete; [`evaluate`] then finds the version only for a
/// client that runs that very file
/// ([`crate::opencode_version::recorded_version`]). The deck chooses the file
/// from the PATH it handed the pane, never from the process table. Blocking:
/// [`run_monitor`] runs it beside its looks, not before them, so a slow
/// `--version` delays no pane's notices.
pub fn probe_owed(
    watched: &[Watched],
    daemon_path: Option<&std::ffi::OsStr>,
    detect: &dyn Fn(&Path, Option<&std::ffi::OsStr>) -> Option<Version>,
) {
    let mut asked = HashSet::new();
    for w in watched {
        if let SpawnProbe::Owed { path } = &w.spawn_probe
            && asked.insert(path.as_deref().or(daemon_path))
        {
            crate::opencode_version::probe_path_opencode_with(
                path.as_deref().or(daemon_path),
                daemon_path,
                detect,
            );
        }
    }
}

/// Issue #2445: start [`probe_owed`] for `watched` on a blocking thread of its
/// own, unless one is still running (`running`) or no agent is owed a probe.
/// Its answers are recorded for the next look; a hung probe holds back only
/// the next batch, never the looks.
fn spawn_owed_probes(watched: &[Watched], running: &std::sync::Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::atomic::Ordering;
    let owed: Vec<Watched> = watched
        .iter()
        .filter(|w| matches!(w.spawn_probe, SpawnProbe::Owed { .. }))
        .cloned()
        .collect();
    if owed.is_empty() || running.swap(true, Ordering::SeqCst) {
        return;
    }
    struct Done(std::sync::Arc<std::sync::atomic::AtomicBool>);
    impl Drop for Done {
        fn drop(&mut self) {
            self.0.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }
    let done = Done(running.clone());
    tokio::task::spawn_blocking(move || {
        let _done = done;
        probe_owed(
            &owed,
            std::env::var_os("PATH").as_deref(),
            &crate::opencode_version::detect,
        );
    });
}

/// What the daemon remembers between samples: when it first saw each agent's
/// current client, so a notice that needs time waits for it, and a new client
/// (OpenCode restarted inside the pane) starts the wait again; and which
/// wrapper-started clients' generations it has already passed on to be
/// remembered ([`Watch::take_confirmed`]); and, per agent, the first client it
/// identified (its pid and executable), the only client a direct spawn's
/// version vouches for ([`evaluate`]).
#[derive(Debug, Default)]
pub struct Watch {
    first_seen: HashMap<String, (i32, std::time::Instant)>,
    confirmed_for: HashMap<String, (i32, Major)>,
    confirmed: Vec<Major>,
    servers: HashMap<String, crate::platform::proc::AgentServer>,
    spawned_clients: HashMap<String, ClientGeneration>,
}

/// Issue #1757: a client as the watch identified it — its pid and the
/// executable it ran then. A different pid, or the same pid running another
/// executable (an `exec`), is another client.
type ClientGeneration = (i32, Option<PathBuf>);

impl Watch {
    /// How long `agent_id`'s client `client_pid` has been seen as of `now`,
    /// remembering it from now if it is new.
    pub fn seen_for(
        &mut self,
        agent_id: &str,
        client_pid: i32,
        now: std::time::Instant,
    ) -> Duration {
        let entry = self
            .first_seen
            .entry(agent_id.to_string())
            .or_insert((client_pid, now));
        if entry.0 != client_pid {
            *entry = (client_pid, now);
        }
        now.saturating_duration_since(entry.1)
    }

    /// Forget every agent except `keep`.
    pub fn retain(&mut self, keep: &HashSet<&str>) {
        self.first_seen.retain(|id, _| keep.contains(id.as_str()));
        self.confirmed_for
            .retain(|id, _| keep.contains(id.as_str()));
        self.servers.retain(|id, _| keep.contains(id.as_str()));
        self.spawned_clients
            .retain(|id, _| keep.contains(id.as_str()));
    }

    /// Issue #1757: is `client` the first client the watch identified for
    /// `agent_id`, the one its spawn started? The first client identified is
    /// remembered as that one, for as long as the agent is watched: a pane
    /// that runs no client for a while and then another one has not started
    /// its spawn's client again ([`Self::forget`] keeps it).
    fn is_spawned_client(&mut self, agent_id: &str, client: &Client) -> bool {
        let generation = self
            .spawned_clients
            .entry(agent_id.to_string())
            .or_insert_with(|| (client.pid, client.exe.clone()));
        generation.0 == client.pid && generation.1 == client.exe
    }

    /// What a watch that starts over after a failed look keeps
    /// ([`run_monitor`]): which client each agent's spawn started, so a client
    /// that replaced it meanwhile is not taken for it.
    fn starting_over(spawned_clients: HashMap<String, ClientGeneration>) -> Self {
        Self {
            spawned_clients,
            ..Self::default()
        }
    }

    /// Forget `agent_id`'s client (the pane runs none now). Which client its
    /// spawn started is kept ([`Self::is_spawned_client`]).
    pub fn forget(&mut self, agent_id: &str) {
        self.first_seen.remove(agent_id);
        self.confirmed_for.remove(agent_id);
        self.servers.remove(agent_id);
    }

    /// Issue #1757: the private server identified for `agent_id` on the last
    /// look ([`evaluate`]): its client, and that client's private server, for
    /// a client whose version is known to be 2.x. `None` otherwise — no
    /// client, no private server, OpenCode 1.x, or a version the deck does
    /// not know.
    pub fn private_server(&self, agent_id: &str) -> Option<crate::platform::proc::AgentServer> {
        self.servers.get(agent_id).copied()
    }

    /// Issue #1757: every private server identified on the last look
    /// ([`Self::private_server`]), by agent: what the daemon hands the
    /// shell-activity scan, clearing every other agent's
    /// ([`crate::agent_pty::AgentPtyRegistry::publish_opencode_private_servers`]).
    pub fn private_servers(&self) -> Vec<(String, crate::platform::proc::AgentServer)> {
        let mut servers: Vec<_> = self
            .servers
            .iter()
            .map(|(id, server)| (id.clone(), *server))
            .collect();
        servers.sort_by(|a, b| a.0.cmp(&b.0));
        servers
    }

    /// Note that `agent_id`'s wrapper-started client `client_pid` runs
    /// generation `major`, queueing it for [`Self::take_confirmed`] the first
    /// time that client is seen to.
    fn confirm(&mut self, agent_id: &str, client_pid: i32, major: Major) {
        if self.confirmed_for.get(agent_id) != Some(&(client_pid, major)) {
            self.confirmed_for
                .insert(agent_id.to_string(), (client_pid, major));
            self.confirmed.push(major);
        }
    }

    /// The generations wrapper-started clients were newly seen to run since
    /// the last call, oldest first: the generation to remember for the
    /// next install that has no command to look at
    /// ([`crate::opencode_manage::remember_layout`]).
    pub fn take_confirmed(&mut self) -> Vec<Major> {
        std::mem::take(&mut self.confirmed)
    }
}

/// How long before the deck first saw a client its plugin's last sign may be
/// and still count for that client: the plugin can report as OpenCode
/// starts, up to a poll before the first sample sees the process.
pub const REPORT_SLACK: Duration = Duration::from_secs(10);

/// One look at every watched agent: the notice each one's card should carry
/// now, from the process sample `rows`.
///
/// - The client's version is what `version_of` gives the client's binary.
///   When that is unknown and the agent's command named the binary directly,
///   it is the agent's [`Watched::spawn_version`], for the first client the
///   watch identified in the pane (its pid and executable then) and no other:
///   that client is what the deck started, even when the file it runs is
///   another one (an npm launcher script that `exec`s the native binary,
///   audit F3), but a client that replaced it — another pid, or the same pid
///   running another executable — may be any version (issue #1757: a
///   command such as `/opt/v2/opencode; /opt/v1/opencode` runs a 1.x client
///   after the 2.x one it was probed as). The first client identified is
///   taken to be the spawn's, so one that replaced it before the watch's
///   first look still gets the spawn's version. In production `version_of` is
///   [`crate::opencode_version::recorded_version`], which only reads what a
///   probe recorded (a direct command's binary, or the `opencode` a
///   wrapper's PATH resolves to, asked at its spawn or, for an undeclared
///   wrapper that its hooks revealed later, by [`probe_owed`]) and runs
///   nothing, so a client running a file no probe asked has an unknown
///   version (and gets neither the
///   shared-service nor the unsupported-version notice). A wrapper-started
///   client whose version is known this way has its generation queued on
///   `watch` ([`Watch::take_confirmed`]).
/// - `last_report` gives, per agent, when its plugin last showed it runs (a
///   receiver registered, or a native hook event). It counts only when it is
///   no older than [`REPORT_SLACK`] before the deck first saw the agent's
///   current client, so a sign from an earlier OpenCode in the same pane does
///   not vouch for one restarted with a broken plugin (review N1).
pub fn evaluate(
    watched: &[Watched],
    rows: &[ProcRow],
    watch: &mut Watch,
    now: std::time::Instant,
    version_of: &dyn Fn(&Path) -> Option<Version>,
    last_report: &HashMap<String, std::time::Instant>,
) -> Vec<(Watched, Option<AgentNotice>)> {
    let keep: HashSet<&str> = watched.iter().map(|w| w.agent_id.as_str()).collect();
    watch.retain(&keep);
    watched
        .iter()
        .map(|w| {
            let notice = match find_client(rows, w.root_pid) {
                None => {
                    watch.forget(&w.agent_id);
                    None
                }
                Some(client) => {
                    let seen_for = watch.seen_for(&w.agent_id, client.pid, now);
                    let spawned = watch.is_spawned_client(&w.agent_id, &client);
                    let recorded = client.exe.as_deref().and_then(version_of);
                    let version = match w.spawn_version {
                        Some(version) => recorded.or(spawned.then_some(version)),
                        None => {
                            if let Some(version) = recorded {
                                watch.confirm(&w.agent_id, client.pid, Major::of(version));
                            }
                            recorded
                        }
                    };
                    // Issue #1757: the pair the shell-activity scan may treat
                    // as part of the agent rather than as a command. Only on a
                    // known 2.x: on 1.x the shell tool runs in the client, so
                    // a tool starting `opencode serve --stdio` is this shape.
                    // Recomputed on every look, so a client that changed (or
                    // whose version is no longer known) loses it here.
                    // Issue #2441: and its process daemon, only on a known
                    // 2.3 or later: before 2.3 there is none, and the shell
                    // tool runs its commands as the server's direct children,
                    // so a tool could start that shape.
                    match (version.map(Major::of), client.private_server) {
                        (Some(Major::V2), Some(server_pid)) => {
                            watch.servers.insert(
                                w.agent_id.clone(),
                                crate::platform::proc::AgentServer {
                                    client_pid: client.pid,
                                    server_pid,
                                    process_daemon_pid: client.process_daemon.filter(|_| {
                                        version.is_some_and(|v| v >= PROCESS_DAEMON_FLOOR)
                                    }),
                                },
                            );
                        }
                        _ => {
                            watch.servers.remove(&w.agent_id);
                        }
                    }
                    let first_seen = now.checked_sub(seen_for + REPORT_SLACK);
                    let reporting = last_report
                        .get(&w.agent_id)
                        .is_some_and(|&at| first_seen.is_none_or(|from| at >= from));
                    notice_for(&client, version, seen_for, reporting)
                }
            };
            (w.clone(), notice)
        })
        .collect()
}

/// The daemon's watch: every [`POLL_INTERVAL`], sample the process trees of
/// the agents [`crate::agent_pty::AgentPtyRegistry::opencode_watch_list`]
/// names and set each one's card notice
/// ([`crate::inbox_hub::InboxHub::set_agent_notice`], which tells the clients
/// only of a change). Takes no sample while no OpenCode agent runs. One
/// sample at a time: a sample that stalls (a `ps` stuck on a hung filesystem)
/// stalls this watch and nothing else, and never starts a second one. It
/// never runs a binary it finds in the process table: versions come only from
/// a probe's record ([`evaluate`]), of a file the deck chose from the PATH it
/// handed the pane, at the spawn or, for an undeclared wrapper, beside its
/// looks ([`probe_owed`], issue #2445). A wrapper-started client whose version
/// that record gives has its generation remembered
/// ([`crate::opencode_manage::remember_layout`], in the deck's own state, not
/// in OpenCode's config), for the next install that has no command to look
/// at.
pub async fn run_monitor(
    registry: std::sync::Arc<crate::agent_pty::AgentPtyRegistry>,
    state: crate::state::SharedState,
) {
    let mut watch = Watch::default();
    let owed_probes = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut ticker = tokio::time::interval(POLL_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        ticker.tick().await;
        let watched = registry.opencode_watch_list();
        if watched.is_empty() {
            watch.retain(&HashSet::new());
            // Issue #1757: no agent is watched, so none keeps an identity.
            registry.publish_opencode_private_servers(&[]);
            continue;
        }
        let mut last_report: HashMap<String, std::time::Instant> = watched
            .iter()
            .filter_map(|w| {
                registry
                    .inbox()
                    .integration_registered_at(&w.pane_id, &w.agent_id)
                    .map(|at| (w.agent_id.clone(), at))
            })
            .collect();
        {
            let state = state.read().await;
            for w in &watched {
                // The newest native hook event of this pane's agent (review
                // F3/F9: not `last_activity`, which wrapper and
                // daemon-synthetic frames also move, and which is wall-clock).
                let hooked = state
                    .sessions
                    .values()
                    .filter(|session| {
                        session.pane_id.as_deref() == Some(w.pane_id.as_str())
                            && session
                                .agent_id
                                .as_deref()
                                .is_none_or(|agent| agent == w.agent_id)
                    })
                    .filter_map(|session| session.last_native_hook_at)
                    .max();
                if let Some(at) = hooked {
                    let entry = last_report.entry(w.agent_id.clone()).or_insert(at);
                    *entry = (*entry).max(at);
                }
            }
        }
        // Issue #2445: the version an undeclared wrapper's spawn did not
        // record, for a later look.
        spawn_owed_probes(&watched, &owed_probes);
        let spawned_clients = watch.spawned_clients.clone();
        let job = tokio::task::spawn_blocking(move || {
            let roots: Vec<i32> = watched.iter().map(|w| w.root_pid).collect();
            let rows = sample(&roots)?;
            let notices = evaluate(
                &watched,
                &rows,
                &mut watch,
                std::time::Instant::now(),
                &crate::opencode_version::recorded_version,
                &last_report,
            );
            for major in watch.take_confirmed() {
                crate::opencode_manage::remember_layout(major);
            }
            Some((watch, notices))
        });
        let Ok(outcome) = job.await else {
            // The blocking task panicked; start over with a fresh watch.
            watch = Watch::starting_over(spawned_clients);
            // Issue #1757: no look vouches for any identity now.
            registry.publish_opencode_private_servers(&[]);
            continue;
        };
        match outcome {
            Some((kept, notices)) => {
                watch = kept;
                // Issue #1757: what the shell-activity scan may re-root at
                // instead of counting it as a background command — this look's
                // identities, and none for every other agent.
                registry.publish_opencode_private_servers(&watch.private_servers());
                for (w, notice) in notices {
                    registry
                        .inbox()
                        .set_agent_notice(&w.pane_id, &w.agent_id, notice);
                }
            }
            // No process table on this platform, or `ps` failed: no opinion
            // on the notices, so they are left as they are; but no look
            // vouches for an identity either, so every one is cleared.
            None => {
                watch = Watch::starting_over(spawned_clients);
                registry.publish_opencode_private_servers(&[]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_notice::AgentNoticeKind;

    fn row(pid: i32, ppid: i32, exe: &str, argv: &[&str]) -> ProcRow {
        ProcRow {
            pid,
            ppid,
            exe: Some(PathBuf::from(exe)),
            argv: (!argv.is_empty()).then(|| argv.iter().map(|a| a.to_string()).collect()),
        }
    }

    const OC: &str = "/home/u/.opencode/bin/opencode";

    /// The measured 2.2.5 shapes: a wrapper shell running the client, with or
    /// without a private server.
    fn wrapped(client_args: &[&str], child: Option<&[&str]>) -> Vec<ProcRow> {
        let mut rows = vec![
            row(1, 0, "/sbin/init", &[]),
            row(100, 1, "/usr/bin/dash", &[]),
            row(101, 100, "/usr/bin/dash", &[]),
            row(102, 101, OC, client_args),
            row(900, 1, OC, &["opencode", "serve", "--service"]),
        ];
        if let Some(args) = child {
            rows.push(row(103, 102, OC, args));
        }
        rows
    }

    #[test]
    fn a_standalone_client_has_a_private_server_in_the_full_tui_and_in_mini() {
        for client in [
            &["opencode", "--standalone"][..],
            &["opencode", "mini", "--standalone"],
        ] {
            let rows = wrapped(
                client,
                Some(&["opencode", "serve", "--stdio", "--port", "0"]),
            );
            let found = find_client(&rows, 100).expect("the client is found below the wrapper");
            assert_eq!(found.pid, 102);
            assert_eq!(found.private_server, Some(103), "{client:?}");
        }
    }

    #[test]
    fn a_client_on_the_shared_service_has_none_even_when_it_started_the_service() {
        for child in [None, Some(&["opencode", "serve", "--service"][..])] {
            for client in [&["opencode"][..], &["opencode", "mini"]] {
                let rows = wrapped(client, child);
                let found = find_client(&rows, 100).expect("found");
                assert_eq!(found.private_server, None, "{client:?} with {child:?}");
            }
        }
    }

    #[test]
    fn a_pane_without_an_opencode_session_has_no_client() {
        let mut rows = wrapped(&["opencode", "auth", "login"], None);
        assert_eq!(find_client(&rows, 100), None, "a non-session subcommand");
        rows.retain(|r| r.pid != 102);
        assert_eq!(find_client(&rows, 100), None, "no OpenCode at all");
        // The machine's background service is not below the pane.
        assert_eq!(find_client(&rows, 1).map(|c| c.pid), None);
    }

    #[test]
    fn the_client_is_the_topmost_opencode_and_a_direct_command_is_its_own_root() {
        // OpenCode's native binary as the child of a process that is not
        // OpenCode (here node).
        let rows = vec![
            row(200, 1, "/usr/bin/node", &[]),
            row(
                201,
                200,
                "/x/node_modules/opencode-ai/bin/opencode.exe",
                &["opencode"],
            ),
        ];
        assert_eq!(find_client(&rows, 200).map(|c| c.pid), Some(201));
        let direct = wrapped(&["opencode"], None);
        assert_eq!(find_client(&direct, 102).map(|c| c.pid), Some(102));
    }

    #[test]
    fn a_process_whose_executable_could_not_be_read_is_judged_by_its_first_argument() {
        let unread = ProcRow {
            pid: 5,
            ppid: 4,
            exe: None,
            argv: Some(vec!["/opt/opencode".to_string(), "mini".to_string()]),
        };
        assert!(is_opencode(&unread));
        let other = ProcRow {
            argv: Some(vec!["bash".to_string()]),
            ..unread
        };
        assert!(!is_opencode(&other));
    }

    /// Scenario (PRD #2050, audit N2): the OpenCode binary a pane runs was
    /// replaced in place while it ran (an `opencode upgrade`), so Linux
    /// reports its executable as `…/opencode (deleted)`. It is still that
    /// pane's OpenCode client, and its private server still a private
    /// server; a replaced binary of another name is still not OpenCode.
    #[test]
    fn a_replaced_opencode_binary_is_still_opencode() {
        assert!(exe_is_opencode(Path::new("/usr/bin/opencode (deleted)")));
        assert!(exe_is_opencode(Path::new("/x/opencode-1.18.35 (deleted)")));
        assert!(!exe_is_opencode(Path::new("/usr/bin/bash (deleted)")));
        assert!(!exe_is_opencode(Path::new("/usr/bin/opencode (deleted) x")));
        let rows = vec![
            row(100, 1, "/bin/bash", &["bash"]),
            row(101, 100, "/opt/opencode (deleted)", &["opencode"]),
            row(
                102,
                101,
                "/opt/opencode (deleted)",
                &["/opt/opencode", "serve", "--stdio", "--port", "0"],
            ),
        ];
        let client = find_client(&rows, 100).expect("the replaced client is found");
        assert_eq!(client.pid, 101);
        assert!(client.private_server.is_some(), "{client:?}");
    }

    #[test]
    fn subtree_terminates_on_a_cycle() {
        let rows = vec![row(1, 2, "/a", &[]), row(2, 1, "/b", &[])];
        assert_eq!(subtree(&rows, 1).len(), 2);
    }

    fn client(private_server: bool) -> Client {
        Client {
            pid: 1,
            exe: None,
            private_server: private_server.then_some(2),
            process_daemon: None,
        }
    }

    fn kind(notice: Option<AgentNotice>) -> Option<AgentNoticeKind> {
        notice.map(|n| n.kind)
    }

    #[test]
    fn opencode_2_on_the_shared_service_is_reported_after_the_grace() {
        let early = notice_for(
            &client(false),
            Some((2, 2, 5)),
            Duration::from_secs(2),
            false,
        );
        assert_eq!(kind(early), None, "too early to tell");
        let late = notice_for(&client(false), Some((2, 2, 5)), SHARED_GRACE, true);
        assert_eq!(kind(late), Some(AgentNoticeKind::OpencodeSharedService));
        // Even long after, the shared service explains the silence, so the
        // card does not also say the plugin is broken.
        let silent = notice_for(&client(false), Some((2, 2, 5)), SILENT_GRACE * 2, false);
        assert_eq!(kind(silent), Some(AgentNoticeKind::OpencodeSharedService));
    }

    #[test]
    fn a_private_server_or_opencode_1_is_never_the_shared_service() {
        let standalone = notice_for(&client(true), Some((2, 2, 5)), SILENT_GRACE, true);
        assert_eq!(kind(standalone), None);
        let v1 = notice_for(&client(false), Some((1, 19, 5)), SILENT_GRACE, true);
        assert_eq!(kind(v1), None, "1.x runs plugins in the client");
        let unknown = notice_for(&client(false), None, SILENT_GRACE, true);
        assert_eq!(kind(unknown), None, "an unknown version is not called 2.x");
    }

    #[test]
    fn an_opencode_older_than_the_floor_is_reported_at_once() {
        let old = notice_for(&client(false), Some((1, 18, 28)), Duration::ZERO, true);
        assert_eq!(kind(old), Some(AgentNoticeKind::OpencodeUnsupportedVersion));
        let floor = notice_for(&client(false), Some((1, 18, 29)), Duration::ZERO, true);
        assert_eq!(kind(floor), None, "1.18.29 is supported");
        let ancient = notice_for(&client(false), Some((0, 9, 0)), Duration::ZERO, true);
        assert_eq!(
            kind(ancient),
            Some(AgentNoticeKind::OpencodeUnsupportedVersion)
        );
    }

    /// Scenario (review F2): a silent plugin whose OpenCode the deck could not
    /// tell the version of (a wrapper started it) and which has no private
    /// server may be an OpenCode 2 on the shared service, so its notice names
    /// both remedies; with a private server (only a standalone OpenCode 2 has
    /// one) or a known 1.x, the install remedy alone, word for word as before.
    #[test]
    fn an_unknown_version_without_a_private_server_names_both_remedies() {
        let unknown = notice_for(&client(false), None, SILENT_GRACE, false).unwrap();
        assert_eq!(unknown.kind, AgentNoticeKind::OpencodeNotReporting);
        assert_eq!(
            unknown.text,
            crate::agent_notice::OPENCODE_NOT_REPORTING_MAYBE_SHARED
        );
        for (private_server, version) in [(true, None), (false, Some((1, 19, 5)))] {
            let known = notice_for(&client(private_server), version, SILENT_GRACE, false).unwrap();
            assert_eq!(
                known.text,
                crate::agent_notice::OPENCODE_NOT_REPORTING,
                "{private_server} {version:?}"
            );
        }
        assert_eq!(
            kind(notice_for(&client(false), None, SILENT_GRACE, true)),
            None,
            "reporting"
        );
    }

    /// Scenario (audit F3): a pane started directly on an old npm OpenCode,
    /// whose `bin/opencode` is a `#!/bin/sh` launcher that `exec`s a native
    /// binary, so the client's executable is a file nobody probed. The
    /// version the spawn read from the launcher counts for that pane's client,
    /// so the card says the version is too old; a wrapper pane running the
    /// same unprobed file stays unknown.
    #[test]
    fn a_direct_spawns_version_counts_for_its_panes_client() {
        let rows = wrapped(&["opencode"], None);
        let watched = |spawn_version| Watched {
            pane_id: "a".to_string(),
            agent_id: "agent-a".to_string(),
            root_pid: 100,
            spawn_version,
            spawn_probe: SpawnProbe::Done,
        };
        let unprobed = |_: &Path| None;
        let t0 = std::time::Instant::now();
        let direct = evaluate(
            &[watched(Some((1, 0, 0)))],
            &rows,
            &mut Watch::default(),
            t0,
            &unprobed,
            &HashMap::new(),
        );
        assert_eq!(
            direct[0].1.as_ref().map(|n| n.kind),
            Some(AgentNoticeKind::OpencodeUnsupportedVersion)
        );
        let wrapper = evaluate(
            &[watched(None)],
            &rows,
            &mut Watch::default(),
            t0,
            &unprobed,
            &HashMap::new(),
        );
        assert_eq!(wrapper[0].1, None, "unknown, and too early to call silent");
    }

    /// Scenario (review F2): a wrapper pane's client runs the file the deck
    /// probed on the pane's PATH, so its version is known; its generation is
    /// queued once, to be remembered, and again only for a new client. A
    /// direct pane's generation is never queued: its spawn already
    /// remembered it.
    #[test]
    fn a_wrapper_clients_known_generation_is_queued_once_per_client() {
        let rows = wrapped(&["opencode"], None);
        let restarted: Vec<ProcRow> = rows
            .iter()
            .cloned()
            .map(|mut r| {
                if r.pid == 102 {
                    r.pid = 202;
                }
                r
            })
            .collect();
        let wrapper = [Watched {
            pane_id: "a".to_string(),
            agent_id: "agent-a".to_string(),
            root_pid: 100,
            spawn_version: None,
            spawn_probe: SpawnProbe::Done,
        }];
        let v2 = |_: &Path| Some((2, 2, 5));
        let mut watch = Watch::default();
        let t0 = std::time::Instant::now();
        let none = HashMap::new();
        evaluate(&wrapper, &rows, &mut watch, t0, &v2, &none);
        assert_eq!(watch.take_confirmed(), vec![Major::V2]);
        evaluate(&wrapper, &rows, &mut watch, t0 + POLL_INTERVAL, &v2, &none);
        assert_eq!(watch.take_confirmed(), vec![], "the same client");
        evaluate(
            &wrapper,
            &restarted,
            &mut watch,
            t0 + POLL_INTERVAL * 2,
            &v2,
            &none,
        );
        assert_eq!(watch.take_confirmed(), vec![Major::V2], "a new client");

        let direct = [Watched {
            spawn_version: Some((2, 2, 5)),
            ..wrapper[0].clone()
        }];
        let mut watch = Watch::default();
        evaluate(&direct, &rows, &mut watch, t0, &v2, &none);
        assert_eq!(watch.take_confirmed(), vec![]);
    }

    #[test]
    fn a_silent_plugin_is_reported_only_after_its_grace_and_only_while_silent() {
        for version in [Some((1, 19, 5)), Some((2, 2, 5)), None] {
            let starting = notice_for(&client(true), version, SILENT_GRACE / 2, false);
            assert_eq!(kind(starting), None, "{version:?}: still starting");
            let silent = notice_for(&client(true), version, SILENT_GRACE, false);
            assert_eq!(
                kind(silent),
                Some(AgentNoticeKind::OpencodeNotReporting),
                "{version:?}"
            );
            let healthy = notice_for(&client(true), version, SILENT_GRACE * 10, true);
            assert_eq!(kind(healthy), None, "{version:?}: idle but reporting");
        }
    }

    /// Scenario: two OpenCode panes are watched — one standalone whose plugin
    /// reports, one on the shared service — and a third whose OpenCode has
    /// exited. One look after the grace gives the shared one its notice and
    /// the other two none.
    #[test]
    fn evaluate_gives_each_watched_agent_its_own_notice() {
        let mut rows = wrapped(
            &["opencode", "--standalone"],
            Some(&["opencode", "serve", "--stdio"]),
        );
        rows.extend([
            row(300, 1, "/usr/bin/dash", &[]),
            row(301, 300, OC, &["opencode", "mini"]),
            row(400, 1, "/usr/bin/dash", &[]),
        ]);
        let watched = |pane: &str, root| Watched {
            pane_id: pane.to_string(),
            agent_id: format!("agent-{pane}"),
            root_pid: root,
            spawn_version: None,
            spawn_probe: SpawnProbe::Done,
        };
        let all = [watched("a", 100), watched("b", 300), watched("c", 400)];
        let t0 = std::time::Instant::now();
        let reporting = HashMap::from([("agent-a".to_string(), t0)]);
        let v2 = |_: &Path| Some((2, 2, 5));
        let mut watch = Watch::default();
        let first = evaluate(&all, &rows, &mut watch, t0, &v2, &reporting);
        assert!(
            first.iter().all(|(_, n)| n.is_none()),
            "nothing before the grace"
        );
        let later = evaluate(&all, &rows, &mut watch, t0 + SHARED_GRACE, &v2, &reporting);
        let kinds: Vec<_> = later
            .iter()
            .map(|(w, n)| (w.pane_id.as_str(), n.as_ref().map(|n| n.kind)))
            .collect();
        assert_eq!(
            kinds,
            vec![
                ("a", None),
                ("b", Some(AgentNoticeKind::OpencodeSharedService)),
                ("c", None),
            ]
        );
    }

    /// Scenario: an OpenCode pane whose plugin reported once, then OpenCode
    /// was restarted in the same pane with a plugin that never reports. The
    /// old sign does not vouch for the new client, so after the grace its
    /// card says the integration is not working; a sign from the new client
    /// clears it (review N1).
    #[test]
    fn a_sign_from_an_earlier_opencode_does_not_vouch_for_a_restarted_one() {
        let rows_with = |client_pid: i32| {
            vec![
                row(1, 0, "/sbin/init", &[]),
                row(100, 1, "/usr/bin/dash", &[]),
                row(client_pid, 100, OC, &["opencode", "--standalone"]),
                row(
                    client_pid + 1,
                    client_pid,
                    OC,
                    &["opencode", "serve", "--stdio"],
                ),
            ]
        };
        let watched = [Watched {
            pane_id: "a".to_string(),
            agent_id: "agent-a".to_string(),
            root_pid: 100,
            spawn_version: None,
            spawn_probe: SpawnProbe::Done,
        }];
        let v2 = |_: &Path| Some((2, 2, 5));
        let mut watch = Watch::default();
        let t0 = std::time::Instant::now();
        let mut last_report = HashMap::from([("agent-a".to_string(), t0)]);
        let kind_at = |watch: &mut Watch, rows: &[ProcRow], at, last: &HashMap<_, _>| {
            evaluate(&watched, rows, watch, at, &v2, last)[0]
                .1
                .as_ref()
                .map(|n| n.kind)
        };
        let first = rows_with(102);
        assert_eq!(kind_at(&mut watch, &first, t0, &last_report), None);
        assert_eq!(
            kind_at(&mut watch, &first, t0 + SILENT_GRACE * 2, &last_report),
            None,
            "idle but its plugin reported"
        );
        // OpenCode restarted in the pane, long after that sign.
        let restarted = rows_with(202);
        let t1 = t0 + SILENT_GRACE * 3;
        assert_eq!(kind_at(&mut watch, &restarted, t1, &last_report), None);
        assert_eq!(
            kind_at(&mut watch, &restarted, t1 + SILENT_GRACE, &last_report),
            Some(AgentNoticeKind::OpencodeNotReporting),
            "the earlier OpenCode's sign does not count"
        );
        last_report.insert("agent-a".to_string(), t1 + SILENT_GRACE);
        assert_eq!(
            kind_at(&mut watch, &restarted, t1 + SILENT_GRACE * 2, &last_report),
            None
        );
    }

    #[test]
    fn the_subcommand_is_found_past_leading_flags_and_serve_as_words() {
        let rows = wrapped(&["opencode", "--auto", "auth", "login"], None);
        assert_eq!(find_client(&rows, 100), None, "`auth` behind a flag");
        let rows = wrapped(&["opencode", "--log-level", "info", "mini"], None);
        assert_eq!(find_client(&rows, 100).map(|c| c.pid), Some(102));
        let split: Vec<String> = [
            "/Users/u/Application",
            "Support/oc/opencode",
            "serve",
            "--stdio",
        ]
        .iter()
        .map(|a| a.to_string())
        .collect();
        assert!(serves_stdio(&split), "a path `ps` split on its space");
        assert!(!serves_stdio(&[
            "opencode".to_string(),
            "serve".to_string()
        ]));
        assert!(!serves_stdio(
            &["serve".to_string(), "--stdio".to_string()][..1]
        ));
    }

    #[test]
    fn the_watch_restarts_the_wait_for_a_new_client() {
        let mut watch = Watch::default();
        let t0 = std::time::Instant::now();
        assert_eq!(watch.seen_for("a", 10, t0), Duration::ZERO);
        assert_eq!(
            watch.seen_for("a", 10, t0 + Duration::from_secs(7)),
            Duration::from_secs(7)
        );
        assert_eq!(
            watch.seen_for("a", 11, t0 + Duration::from_secs(8)),
            Duration::ZERO
        );
        watch.retain(&HashSet::new());
        assert_eq!(
            watch.seen_for("a", 11, t0 + Duration::from_secs(9)),
            Duration::ZERO
        );
    }

    /// Scenario: an OpenCode 2 started by an undeclared wrapper, whose own
    /// hooks revealed it after its spawn (which therefore probed nothing),
    /// runs a client with a private server. The watch asks the `opencode` the
    /// pane's PATH resolves to `--version` once, before its look, so the look
    /// names the private server instead of leaving it to count as a
    /// background command; a pane whose spawn already probed is asked
    /// nothing, and a client running another file stays unknown (issue
    /// #2445).
    #[cfg(unix)]
    #[test]
    fn an_undeclared_wrappers_owed_probe_names_its_private_server() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = crate::test_temp::tempdir().unwrap();
        let pane_bin = dir.path().join("pane-bin");
        let daemon_bin = dir.path().join("daemon-bin");
        let elsewhere = dir.path().join("elsewhere");
        for bin_dir in [&pane_bin, &daemon_bin, &elsewhere] {
            std::fs::create_dir_all(bin_dir).unwrap();
            let bin = bin_dir.join("opencode");
            crate::test_isolation::write_script(
                &bin,
                format!("#!/bin/sh\n# {}\n", bin_dir.display()),
            )
            .unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let client_exe = pane_bin.join("opencode");
        let rows = |exe: &Path| {
            let exe = exe.to_str().unwrap();
            vec![
                row(1, 0, "/sbin/init", &[]),
                row(100, 1, "/usr/bin/dash", &[]),
                row(102, 100, exe, &["opencode", "--standalone", "--auto"]),
                row(
                    103,
                    102,
                    exe,
                    &["opencode", "serve", "--stdio", "--port", "0"],
                ),
            ]
        };
        let owed = Watched {
            pane_id: "a".to_string(),
            agent_id: "agent-a".to_string(),
            root_pid: 100,
            spawn_version: None,
            spawn_probe: SpawnProbe::Owed {
                path: Some(pane_bin.clone().into_os_string()),
            },
        };
        let asked = std::cell::RefCell::new(Vec::new());
        let detect = |path: &Path, _: Option<&std::ffi::OsStr>| {
            asked.borrow_mut().push(path.to_path_buf());
            crate::opencode_version::detect_with(path, |_| Some("opencode v2.2.7".to_string()))
        };
        let daemon_path = daemon_bin.clone().into_os_string();
        let none = HashMap::new();
        let t0 = std::time::Instant::now();

        let mut watch = Watch::default();
        evaluate(
            std::slice::from_ref(&owed),
            &rows(&client_exe),
            &mut watch,
            t0,
            &crate::opencode_version::recorded_version,
            &none,
        );
        assert_eq!(
            watch.private_server("agent-a"),
            None,
            "nothing probed yet: the version is unknown"
        );

        probe_owed(std::slice::from_ref(&owed), Some(&daemon_path), &detect);
        assert_eq!(
            *asked.borrow(),
            vec![client_exe.clone()],
            "the pane's PATH wins"
        );
        evaluate(
            std::slice::from_ref(&owed),
            &rows(&client_exe),
            &mut watch,
            t0,
            &crate::opencode_version::recorded_version,
            &none,
        );
        assert_eq!(
            watch.private_server("agent-a"),
            Some(crate::platform::proc::AgentServer {
                client_pid: 102,
                server_pid: 103,
                process_daemon_pid: None,
            }),
            "the probed file's client has its private server named"
        );

        // A pane handed no PATH is probed on the daemon's.
        asked.borrow_mut().clear();
        let no_path = Watched {
            spawn_probe: SpawnProbe::Owed { path: None },
            ..owed.clone()
        };
        probe_owed(std::slice::from_ref(&no_path), Some(&daemon_path), &detect);
        assert_eq!(*asked.borrow(), vec![daemon_bin.join("opencode")]);

        // Several panes on one PATH are asked once per batch.
        asked.borrow_mut().clear();
        let sibling = Watched {
            agent_id: "agent-b".to_string(),
            ..owed.clone()
        };
        probe_owed(
            &[owed.clone(), no_path, sibling],
            Some(&daemon_path),
            &detect,
        );
        assert_eq!(
            *asked.borrow(),
            vec![client_exe.clone(), daemon_bin.join("opencode")],
            "one probe per distinct PATH"
        );

        // A spawn that probed is asked nothing here.
        asked.borrow_mut().clear();
        let probed = Watched {
            spawn_probe: SpawnProbe::Done,
            ..owed.clone()
        };
        probe_owed(&[probed], Some(&daemon_path), &detect);
        assert!(asked.borrow().is_empty());

        // A client running a file nobody probed is still unknown.
        let mut watch = Watch::default();
        evaluate(
            std::slice::from_ref(&owed),
            &rows(&elsewhere.join("opencode")),
            &mut watch,
            t0,
            &crate::opencode_version::recorded_version,
            &none,
        );
        assert_eq!(watch.private_server("agent-a"), None);
    }
}
