//! PRD #1741: export what the deck knows about every agent run as
//! OpenTelemetry traces, and hand agents it starts the configuration and the
//! identifying attributes that join their own telemetry to the deck's run.
//!
//! **Off unless configured.** Everything starts from [`config::TelemetryConfig`],
//! which is `None` unless the daemon's environment names an OTLP endpoint (the
//! standard `OTEL_*` variables). With it `None` nothing here spawns a task,
//! opens a socket, or adds a single variable to a spawned agent's environment.
//!
//! **Metadata only, by construction.** Every attribute the deck puts on a span
//! or a span event is keyed by an [`AttrKey`], a closed enum, so the set of keys
//! the exporter can emit is the allow-list itself rather than a filter applied
//! to something wider. The values are identifiers, enum names, counts and
//! hashes. Prompts, output, tool details, titles, working directories, status
//! details, environment values and header values never enter a span. The
//! tracker matches an event to its run by pane and agent id and applies it to
//! that run's own copy of the card state ([`crate::state::AppState`]), which
//! does hold content; what it reads back is typed: the card's status, mapped to
//! one of a fixed set of names, and the number and CI result of the card's pull
//! request. One value is read from an event's text, and only through a filter:
//! a shell command's program and first word ([`operation::classify`]),
//! each kept only when it has the shape of a command word, and never the first
//! word of a program that prints or searches text, and the same two of each
//! later command of a chained line and of the command a known wrapper runs
//! ([`operation::describe`]). When that filter names no program, which of
//! the deck's fixed decline names ([`operation::Decline`]) the span carries
//! depends on the command's shape, but no character of the command is in it.
//! No other value on a span is
//! read from an event: the rest come from the
//! spawn (its ids, role and orchestration), the deck's own counts and enum
//! names, the configuration and host, and the git probes (a commit hash and the
//! repository's name). A test feeds
//! sentinel strings through every content-bearing field to prove they do not
//! come out the other end (`tests` in [`otlp`]), and another sends them through
//! the whole exporter over both protocols (`tests` in [`exporter`]).
//!
//! **Hand-rolled OTLP, deliberately.** The payload is the small subset of
//! `opentelemetry.proto.collector.trace.v1.ExportTraceServiceRequest` the deck
//! fills, encoded as protobuf ([`otlp::encode_protobuf`]) or OTLP/JSON
//! ([`otlp::encode_json`]) and posted with the `reqwest` client the crate
//! already depends on. The `opentelemetry` SDK crates would add `prost`,
//! `opentelemetry-proto` and the SDK runtime to a build that has none of them,
//! for a producer that emits six span names.
//!
//! The module is self-contained: the daemon and the agent spawn path each reach
//! it through one call per lifecycle point — [`start_for_daemon`] and
//! [`teardown_began`], [`prepare_spawn`] and [`commit_spawn`], [`agent_exited`],
//! [`observe_pane_input`] and [`observe_delegate_posted`] — so what telemetry
//! does at each of them is decided
//! here, not at the call site. The deck's entrypoint has one more: the `PATH`
//! shim that switches on Codex's and Devin's own telemetry runs there
//! ([`shim::run_if_invoked`]).

/// PRD #1858: what each run consumed and how it ended, read from each
/// agent's own usage record and exported on the run's span. The record's
/// work-item and roll-up halves (PRD #633's prototype) are for #1860 and are
/// exercised by its tests only, hence the `dead_code` allowance outside them.
#[cfg_attr(not(test), allow(dead_code))]
pub mod accounting;
pub mod ci;
/// PRD #1859: the core of `dot-agent-deck-collector`, a separate binary
/// (`src/bin/dot-agent-deck-collector.rs`). Nothing in the deck calls it.
#[cfg(unix)]
pub mod collector;
pub mod config;
pub mod exporter;
pub mod handoff;
pub mod health;
pub mod input;
pub mod launch;
pub mod logs;
pub mod nested;
pub mod operation;
pub mod otlp;
pub mod propagation;
pub mod resource;
pub mod run_context;
pub mod shim;
pub mod skill;
pub mod span;
pub mod tracker;

pub use config::{Protocol, TelemetryConfig};
pub use exporter::{AgentHost, DispatchNaming, PreparedRun, Telemetry};
pub use tracker::{EndReason, OrchestrationInfo, RunStart, RunTracker};

use std::sync::Arc;

/// Daemon start: clear the per-run agent configuration files a daemon that
/// ended without its teardown (a crash, a SIGKILL) left behind, read the
/// configuration from this process's environment, (re)write the `PATH` shim
/// ([`shim`]) running this binary, subscribe the tracker to `event_tx`, and
/// hand `registry` the handle so the agents it spawns get runs. With telemetry
/// off the returned handle does nothing, nothing is subscribed, and
/// `registry` is left alone. On Unix the shim is written either way (PRD
/// #1790 stage 3), and once it is installed [`prepare_spawn`] puts its
/// directory first on an ordinary spawn's `PATH` either way (PR C), with the
/// pass-through switch set when the spawn has no run.
///
/// Installs no signal handler: when the daemon's teardown begins is told by
/// the daemon itself ([`teardown_began`]).
pub fn start_for_daemon(
    event_tx: &tokio::sync::broadcast::Sender<crate::event::BroadcastMsg>,
    registry: &Arc<crate::agent_pty::AgentPtyRegistry>,
    config_dir: std::path::PathBuf,
) -> Arc<Telemetry> {
    let env = config::process_env();
    // Issue #1981 M8: the daemon's warnings and errors, when the binary
    // installed the layer that collects them.
    logs::start_for_daemon(&env);
    let telemetry = start_from(
        &env,
        config_dir,
        crate::platform::paths::executable_path().as_deref(),
        event_tx,
        registry,
    );
    let registry = Arc::downgrade(registry);
    telemetry.set_dispatch_lookup(Box::new(move |run| {
        dispatch_name(&*registry.upgrade()?, run)
    }));
    telemetry
}

/// `deck.dispatch.name` for the open run `run`: the name, exactly as it was
/// dispatched, of the live unit the deck's record of dispatched units says
/// its generation belongs to
/// ([`crate::dispatched_units::DispatchedUnits::unit_of_generation`]). Never
/// read from the pane id or the branch, which hold a shortened slug of it.
fn dispatch_name(
    registry: &crate::agent_pty::AgentPtyRegistry,
    run: &tracker::RunGeneration,
) -> Option<String> {
    registry
        .dispatched_units()
        .unit_of_generation(
            Some(&run.pane_id),
            run.agent_id.as_deref()?,
            run.orchestration_id.as_deref(),
        )
        .map(|unit| unit.name.clone())
}

/// The dispatch path, before it spawns the unit `name` in `worktree`: name
/// the runs the spawn prepares there from their start
/// ([`Telemetry::begin_dispatch`]). Drop the result once the spawn is over,
/// passing it to [`dispatch_spawned`] first when the spawn succeeded.
pub fn begin_dispatch(
    registry: &crate::agent_pty::AgentPtyRegistry,
    name: &str,
    worktree: &std::path::Path,
) -> Option<DispatchNaming> {
    registry.telemetry()?.begin_dispatch(name, worktree)
}

/// The dispatch path, once the spawn [`begin_dispatch`] named runs for
/// started the unit as `handle`: name the runs of its generations and of its
/// orchestration instance.
pub fn dispatch_spawned(naming: Option<DispatchNaming>, handle: &crate::spawn::SpawnHandle) {
    let Some(naming) = naming else {
        return;
    };
    let agents: Vec<(String, String)> = handle
        .agents
        .iter()
        .map(|agent| (agent.pane_id.clone(), agent.id.clone()))
        .collect();
    naming.spawned(&agents, handle.orchestration_id.as_deref());
}

/// `config_dir` holds this daemon's per-run agent configuration files and its
/// shim directory; `deck` is the binary the shim runs, and no shim is written
/// without one. The leftovers are removed whether or not telemetry is on now:
/// no run of this daemon exists yet to own one, and the daemon before it may
/// have exported.
fn start_from(
    env: &config::EnvMap,
    config_dir: std::path::PathBuf,
    deck: Option<&str>,
    event_tx: &tokio::sync::broadcast::Sender<crate::event::BroadcastMsg>,
    registry: &crate::agent_pty::AgentPtyRegistry,
) -> Arc<Telemetry> {
    launch::remove_leftover_config_files(&config_dir);
    exporter::remove_leftover_usage_files(&config_dir);
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut telemetry = Telemetry::start_in(env, config_dir.clone());
    // PRD #1790 stage 3: the shim is written whether or not telemetry is on,
    // since a restore resumes an agent through it. PR C: once installed, an
    // ordinary spawn's `PATH` gains its directory either way (`prepare_spawn`,
    // from `shim::installed_dir`), for the launch mark; only with telemetry on
    // does the handle hold the directory as well (`set_shim_dir`).
    #[cfg(unix)]
    if let Some(deck) = deck {
        match shim::install(&config_dir, deck) {
            Ok(dir) => {
                shim::record_installed(dir.clone());
                if telemetry.is_enabled() {
                    telemetry.set_shim_dir(dir);
                }
            }
            Err(e) => tracing::warn!(
                "telemetry: the PATH shim could not be written ({e}); Codex and Devin will not \
                 switch on their own telemetry, and no agent can be restored with its \
                 conversation"
            ),
        }
    }
    #[cfg(not(unix))]
    let _ = deck;
    let telemetry = Arc::new(telemetry);
    telemetry.subscribe(event_tx.subscribe());
    if telemetry.is_enabled() {
        registry.set_telemetry(Arc::clone(&telemetry));
    }
    telemetry
}

/// The teardowns no stop client is timing, by the cause the daemon names them
/// with: a restart, whose client waits for the old daemon's endpoint and the
/// successor's answer for far longer than the final flush's own budget, and a
/// lost attach socket, which leaves no client able to wait at all.
const UNTIMED_TEARDOWNS: [&str; 2] = ["restart-daemon", "attach-lost"];

/// The daemon began a teardown it accepted, for `cause`: called where it names
/// what that teardown stops ([`crate::daemon_stop::log_teardown_inventory`]),
/// ahead of the agents' drain, on each path that drains them — a termination
/// signal, `StopDaemon`, `KIND_SHUTDOWN`, a restart, a lost attach socket. A
/// stop the daemon does not act on, such as a signal after it committed to a
/// restart, does not reach it. Where a stop client is timing the daemon's exit
/// its window opened about now, and the final flush is sized to what is left
/// of it ([`Telemetry::teardown_began`]); after one of the
/// `UNTIMED_TEARDOWNS` the flush keeps its own budget.
pub fn teardown_began(telemetry: Option<Arc<Telemetry>>, cause: &str) {
    if let Some(telemetry) = telemetry
        && !UNTIMED_TEARDOWNS.contains(&cause)
    {
        telemetry.teardown_began(std::time::Instant::now());
    }
}

/// The spawn path, before the agent process exists: prepare this generation's
/// run and add its identity to the agent's environment. `None` when telemetry
/// is off or the pane has no id; drop the result to abandon the run when the
/// spawn is refused, and pass it to [`commit_spawn`] once the agent started.
///
/// With no run prepared, [`shim::RUN_ID_ENV`] is set blank unless the spawn
/// sets it itself, which every reader takes as unset: a daemon started inside
/// another deck's agent would otherwise pass that agent's run id on next to
/// this deck's own pane id, and a tool's spans would join the other run
/// (#1902). That holds with telemetry off too, where the work does run under
/// the other deck's agent: the agent's `DOT_AGENT_DECK_PANE_ID` is this deck's
/// either way, so the pair would name a run and a pane that never belonged
/// together.
pub fn prepare_spawn(
    telemetry: Option<Arc<Telemetry>>,
    pane_id: Option<&str>,
    agent_id: &str,
    opts: &mut crate::agent_pty::SpawnOptions<'_>,
    membership: Option<&crate::agent_pty::TabMembership>,
    host: AgentHost,
) -> Option<PreparedRun> {
    let run = prepare_run_for_spawn(telemetry, pane_id, agent_id, opts, membership, host);
    if run.is_none() && !opts.env.iter().any(|(k, _)| k == shim::RUN_ID_ENV) {
        opts.env.push((shim::RUN_ID_ENV.to_string(), String::new()));
    }
    if run.is_none() {
        // PRD #1858: only a run's own usage file, which a prepared run sets,
        // over one the daemon or the spawn inherited from another run.
        opts.env.push((
            accounting::usage_file::USAGE_FILE_ENV.to_string(),
            String::new(),
        ));
        opts.env
            .push((nested::USAGE_LEASE_ENV.to_string(), String::new()));
    }
    // PRD #1858: the agent of this spawn is the pane's own, not nested in
    // the agent of a run the daemon or the spawn inherited these from.
    for key in [nested::INSIDE_RUN_ENV, nested::PARENT_RUN_ID_ENV] {
        opts.env.push((key.to_string(), String::new()));
    }
    // PRD #1790 PR C: the shim goes first on this spawn's `PATH` whatever
    // telemetry says, so a launch by the agent's name passes it and leaves
    // the mark a restore depends on; without a run it adds nothing.
    opts.env.push((
        crate::launch_mark::SHIM_PASSTHROUGH_ENV.to_string(),
        if run.is_some() { "" } else { "1" }.to_string(),
    ));
    #[cfg(unix)]
    if run.is_none()
        && let Some(path) = shim_first_on_path(
            &opts.env,
            std::env::var("PATH").ok().as_deref(),
            shim::installed_dir().as_deref(),
        )
    {
        opts.env.push(("PATH".to_string(), path));
    }
    run
}

/// PRD #1790 PR C: the `PATH` a spawn whose environment overlay is `env`, of
/// a daemon whose own `PATH` is `daemon_path`, gets with the installed shim
/// directory `shim_dir` first; `None` when there is no shim, no `PATH`, or
/// the shim is already first (a restore spawn puts it there itself).
#[cfg(unix)]
fn shim_first_on_path(
    env: &[(String, String)],
    daemon_path: Option<&str>,
    shim_dir: Option<&std::path::Path>,
) -> Option<String> {
    let shim = shim_dir?.to_str()?;
    let path = env
        .iter()
        .rev()
        .find(|(k, _)| k == "PATH")
        .map(|(_, v)| v.as_str())
        .or(daemon_path)?;
    if path == shim || path.starts_with(&format!("{shim}:")) {
        return None;
    }
    // An empty `PATH` is the current directory, and stays so after the
    // shim: `<shim>:` ends in an empty entry.
    Some(format!("{shim}:{path}"))
}

fn prepare_run_for_spawn(
    telemetry: Option<Arc<Telemetry>>,
    pane_id: Option<&str>,
    agent_id: &str,
    opts: &mut crate::agent_pty::SpawnOptions<'_>,
    membership: Option<&crate::agent_pty::TabMembership>,
    host: AgentHost,
) -> Option<PreparedRun> {
    let telemetry = telemetry?;
    let mut start = RunStart::for_spawn(
        pane_id?,
        agent_id,
        opts.agent_type.as_ref(),
        opts.command,
        membership,
    );
    // PRD #1889: the work this attempt serves, decided by the spawn path.
    start.work_id = opts.work_id.as_ref().map(ToString::to_string);
    let run = telemetry.prepare_run_on(
        start,
        &opts.env,
        opts.cwd.map(std::path::PathBuf::from),
        host,
    )?;
    opts.env.extend(run.env.iter().cloned());
    Some(run)
}

/// The spawn path, once the agent is published: open the run
/// [`prepare_spawn`] prepared.
pub fn commit_spawn(run: Option<PreparedRun>) {
    if let Some(run) = run {
        run.commit();
    }
}

/// Issue #2028: the agent `agent_id` on `pane_id` reached the end of its PTY
/// while the deck still held it, so it ended by itself
/// ([`Telemetry::agent_ended_by_itself`]). Called by its PTY reader in the
/// registry's lock hold that decides so, before [`agent_exited`] ends its run.
pub fn agent_ended_by_itself(telemetry: Option<&Telemetry>, pane_id: Option<&str>, agent_id: &str) {
    if let (Some(telemetry), Some(_)) = (telemetry, pane_id) {
        telemetry.agent_ended_by_itself(agent_id);
    }
}

/// The agent `agent_id` on `pane_id` reached the end of its PTY: end its run,
/// as `daemon_shutdown` while the daemon is shutting down, as `exited` when
/// the agent was still registered when its PTY ended (nothing had removed it,
/// so it went by itself, whatever removes it afterwards), and as `closed`
/// otherwise. `exit_status` (the agent's child's, once it has exited) is asked
/// only for an agent that went by itself: its child can close its terminal a
/// moment before it exits, so it is asked again for up to
/// [`EXIT_CODE_WAIT`].
pub fn agent_exited(
    telemetry: Option<Arc<Telemetry>>,
    pane_id: Option<&str>,
    agent_id: &str,
    shutting_down: bool,
    registered_at_eof: bool,
    exit_status: impl Fn() -> Option<portable_pty::ExitStatus>,
) {
    let (Some(telemetry), Some(pane_id)) = (telemetry, pane_id) else {
        return;
    };
    let reason = end_reason(shutting_down, registered_at_eof);
    let code = (reason == EndReason::Exited)
        .then(|| {
            let deadline = std::time::Instant::now() + EXIT_CODE_WAIT;
            loop {
                if let Some(status) = exit_status() {
                    break exit_code(&status);
                }
                if std::time::Instant::now() >= deadline {
                    break None;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        })
        .flatten();
    telemetry.end_run(pane_id, Some(agent_id), reason, code);
}

/// The exit code of a child that exited with `status`, as the run carries
/// it; `None` when a signal ended it, which `portable_pty` names only in its
/// `Display`, or for a code past `i32`.
fn exit_code(status: &portable_pty::ExitStatus) -> Option<i32> {
    let signalled = status.to_string().starts_with("Terminated by");
    if signalled {
        None
    } else {
        i32::try_from(status.exit_code()).ok()
    }
}

/// How long [`agent_exited`] waits for an agent's exit code after its
/// terminal closed.
pub const EXIT_CODE_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

fn end_reason(shutting_down: bool, registered_at_eof: bool) -> EndReason {
    if shutting_down {
        EndReason::DaemonShutdown
    } else if registered_at_eof {
        EndReason::Exited
    } else {
        EndReason::Closed
    }
}

/// The pane writer recorded `bytes` the PTY accepted for `pane_id`. `human` is
/// whether a person typed them at a client rather than the deck writing them
/// itself; only those can be an intervention.
pub fn observe_pane_input(
    telemetry: Option<Arc<Telemetry>>,
    human: bool,
    pane_id: &str,
    bytes: &[u8],
) {
    if let Some(telemetry) = telemetry.filter(|_| human) {
        telemetry.observe_client_input(pane_id, bytes);
    }
}

/// What the delegate path knows once it posted a task to a worker's inbox
/// ([`observe_delegate_posted`]): ids and the worker's role, nothing of the
/// task itself.
#[derive(Debug, Clone, Copy)]
pub struct DelegatePosted<'a> {
    /// The task's inbox message id, the id a scoped report names.
    pub message_id: &'a str,
    pub orchestrator_pane: &'a str,
    pub orchestrator_agent_id: Option<&'a str>,
    pub worker_pane: &'a str,
    pub worker_agent_id: &'a str,
    /// The worker's role.
    pub role: &'a str,
}

/// Issue #1981 M7: the delegate path posted a task to a worker's inbox, which
/// opens its `agent.handoff` ([`handoff`]). Nothing happens when telemetry is
/// off.
pub fn observe_delegate_posted(telemetry: Option<Arc<Telemetry>>, posted: &DelegatePosted<'_>) {
    if let Some(telemetry) = telemetry {
        telemetry.observe_delegate_posted(posted);
    }
}

/// Issue #2099: the deck told an orchestrator that the worker owing `tasks`
/// (delegated tasks' inbox message ids) stopped, as `stopped` says, which ends
/// those tasks' `agent.handoff` spans ([`handoff`]). Nothing happens when
/// telemetry is off.
pub fn observe_worker_stopped(
    telemetry: Option<Arc<Telemetry>>,
    tasks: &[String],
    stopped: handoff::Stopped,
) {
    if let Some(telemetry) = telemetry {
        telemetry.observe_worker_stopped(tasks, stopped);
    }
}

/// Issue #1981 M8: the daemon streamed a pane to a client, `took` from taking
/// the request to having written the pane's screen to it, which goes into
/// the next `daemon.health` span ([`health`]). Nothing happens when
/// telemetry or its health spans are off.
pub fn observe_attach(telemetry: Option<Arc<Telemetry>>, took: std::time::Duration) {
    if let Some(telemetry) = telemetry {
        telemetry.observe_attach(took);
    }
}

/// `deck.telemetry.schema_version`: bumped whenever the attribute set changes
/// in a way that makes data recorded before and after it incomparable.
pub const SCHEMA_VERSION: &str = "6";

/// The service name a span batch carries when `OTEL_SERVICE_NAME` is unset.
pub const DEFAULT_SERVICE_NAME: &str = "dot-agent-deck";

/// The span names the deck emits.
pub const SPAN_AGENT_RUN: &str = "agent.run";
pub const SPAN_AGENT_STATUS: &str = "agent.status";
pub const SPAN_AGENT_OPERATION: &str = "agent.operation";
pub const SPAN_AGENT_CI: &str = "agent.ci";
/// Issue #1981 M7: one delegated task, from its post to its report arriving
/// ([`handoff`]).
pub const SPAN_AGENT_HANDOFF: &str = "agent.handoff";
/// Issue #1981 M7: the orchestrator reading a task's report, from the report
/// arriving to the orchestrator acknowledging it ([`handoff`]).
pub const SPAN_AGENT_HANDOFF_READ: &str = "agent.handoff.read";
/// Issue #1981 M8: the daemon's own health over one interval ([`health`]).
pub const SPAN_DAEMON_HEALTH: &str = "daemon.health";

/// Every span name, for the tests that check what reaches a payload.
#[cfg(test)]
pub const SPAN_NAMES: [&str; 7] = [
    SPAN_AGENT_RUN,
    SPAN_AGENT_STATUS,
    SPAN_AGENT_OPERATION,
    SPAN_AGENT_CI,
    SPAN_AGENT_HANDOFF,
    SPAN_AGENT_HANDOFF_READ,
    SPAN_DAEMON_HEALTH,
];

/// The span event names the deck emits on `agent.run`.
pub const EVENT_STATUS_CHANGE: &str = "deck.status_change";
pub const EVENT_INTERVENTION: &str = "deck.intervention";
pub const EVENT_CI_CHANGE: &str = "deck.ci.change";
/// Issue #2087: the agent loaded a skill ([`skill`]).
pub const EVENT_SKILL: &str = "deck.skill";
pub use accounting::EVENT_MODEL_USAGE;

/// The span events the deck emits on `agent.handoff`: the worker took the
/// task, and its report reached the orchestrator's inbox.
pub const EVENT_HANDOFF_TAKEN: &str = "deck.handoff.taken";
pub const EVENT_HANDOFF_REPORTED: &str = "deck.handoff.reported";

/// Every attribute key the deck can put on a span, a span event, or the
/// resource it builds itself. The closed set IS the allow-list: an attribute
/// cannot be constructed with a key outside it ([`span::Attribute`]).
///
/// The user's own `OTEL_RESOURCE_ATTRIBUTES` pairs are the one exception, and
/// only on the resource: they are configuration the user wrote for exactly this
/// purpose, passed through as written ([`resource::deck_resource`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttrKey {
    ServiceName,
    ServiceVersion,
    HostName,
    SchemaVersion,
    RunId,
    /// PRD #1858: `deck.run.parent_id`, the run an agent started inside
    /// another agent's terminal was started from ([`nested`]).
    ParentRunId,
    PaneId,
    Agent,
    Model,
    Role,
    OrchestrationName,
    OrchestrationId,
    Orchestrator,
    InstructionsCommit,
    RepositoryName,
    /// Issue #1981 M6: the branch checked out where the run started.
    BranchName,
    InvokingSkill,
    IssueNumber,
    PrNumber,
    /// Issue #2096: every pull request a run saw, not only the last.
    PrNumbers,
    EndReason,
    ExitCode,
    InterventionsCount,
    StatusChangesCount,
    Status,
    StatusFrom,
    StatusTo,
    InterventionKind,
    OperationProgram,
    OperationWord,
    OperationCommands,
    OperationWrappedProgram,
    OperationWrappedWord,
    /// Issue #2088: why the first command names no program, and the syntax
    /// that stopped it.
    OperationDeclined,
    OperationDeclinedSyntax,
    /// Issue #1981: why the deck ended an `agent.operation` itself.
    OperationEnd,
    OperationsCount,
    /// Issue #2087: a defined skill's name, on a `deck.skill` event.
    SkillName,
    /// Issue #2087: how many skills the run loaded.
    SkillsCount,
    CiFrom,
    CiTo,
    CiResult,
    CiChecksPassing,
    CiChecksFailing,
    CiChecksSkipped,
    CiRoundsCount,
    CiFailuresCount,
    AgentSource,
    DispatchName,
    /// PRD #1889: the work the run's attempt serves, the agent's
    /// `DOT_AGENT_DECK_WORK_ID`.
    WorkId,
    /// Issue #1981 M7: an `agent.handoff`'s task id, the worker's run, how
    /// it ended and, when its task never reached the worker, why; and the
    /// reports an orchestrator run received that named no task.
    HandoffId,
    HandoffWorkerRunId,
    HandoffOutcome,
    HandoffUndeliverableReason,
    HandoffsUncorrelatedCount,
    /// Issue #1981 M8: what a `daemon.health` span measures.
    DaemonMemoryRss,
    DaemonRunsOpen,
    HookLatencyCount,
    HookLatencyP50,
    HookLatencyP95,
    HookLatencyMax,
    /// Issue #1981 M8: how long attaches took on a `daemon.health` span.
    AttachLatencyCount,
    AttachLatencyP50,
    AttachLatencyP95,
    AttachLatencyMax,
    SpansDropped,
    /// Issue #1981 M8: a daemon log record's callsite ([`logs`]).
    LogTarget,
    CodeFilePath,
    CodeLineNumber,
    LogFields,
    LogsDropped,
    /// PRD #1858: a run's usage and termination, and one model's usage on a
    /// `deck.model_usage` event ([`accounting::AccountingKey`]).
    Accounting(accounting::AccountingKey),
}

impl AttrKey {
    /// Every key, for the allow-list test.
    #[cfg(test)]
    pub const ALL: &'static [AttrKey] = &[
        AttrKey::ServiceName,
        AttrKey::ServiceVersion,
        AttrKey::HostName,
        AttrKey::SchemaVersion,
        AttrKey::RunId,
        AttrKey::ParentRunId,
        AttrKey::PaneId,
        AttrKey::Agent,
        AttrKey::Model,
        AttrKey::Role,
        AttrKey::OrchestrationName,
        AttrKey::OrchestrationId,
        AttrKey::Orchestrator,
        AttrKey::InstructionsCommit,
        AttrKey::RepositoryName,
        AttrKey::BranchName,
        AttrKey::InvokingSkill,
        AttrKey::IssueNumber,
        AttrKey::PrNumber,
        AttrKey::PrNumbers,
        AttrKey::EndReason,
        AttrKey::ExitCode,
        AttrKey::InterventionsCount,
        AttrKey::StatusChangesCount,
        AttrKey::Status,
        AttrKey::StatusFrom,
        AttrKey::StatusTo,
        AttrKey::InterventionKind,
        AttrKey::OperationProgram,
        AttrKey::OperationWord,
        AttrKey::OperationCommands,
        AttrKey::OperationWrappedProgram,
        AttrKey::OperationWrappedWord,
        AttrKey::OperationDeclined,
        AttrKey::OperationDeclinedSyntax,
        AttrKey::OperationEnd,
        AttrKey::OperationsCount,
        AttrKey::SkillName,
        AttrKey::SkillsCount,
        AttrKey::CiFrom,
        AttrKey::CiTo,
        AttrKey::CiResult,
        AttrKey::CiChecksPassing,
        AttrKey::CiChecksFailing,
        AttrKey::CiChecksSkipped,
        AttrKey::CiRoundsCount,
        AttrKey::CiFailuresCount,
        AttrKey::AgentSource,
        AttrKey::DispatchName,
        AttrKey::WorkId,
        AttrKey::HandoffId,
        AttrKey::HandoffWorkerRunId,
        AttrKey::HandoffOutcome,
        AttrKey::HandoffUndeliverableReason,
        AttrKey::HandoffsUncorrelatedCount,
        AttrKey::DaemonMemoryRss,
        AttrKey::DaemonRunsOpen,
        AttrKey::HookLatencyCount,
        AttrKey::HookLatencyP50,
        AttrKey::HookLatencyP95,
        AttrKey::HookLatencyMax,
        AttrKey::AttachLatencyCount,
        AttrKey::AttachLatencyP50,
        AttrKey::AttachLatencyP95,
        AttrKey::AttachLatencyMax,
        AttrKey::SpansDropped,
        AttrKey::LogTarget,
        AttrKey::CodeFilePath,
        AttrKey::CodeLineNumber,
        AttrKey::LogFields,
        AttrKey::LogsDropped,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            AttrKey::ServiceName => "service.name",
            AttrKey::ServiceVersion => "service.version",
            AttrKey::HostName => "host.name",
            AttrKey::SchemaVersion => "deck.telemetry.schema_version",
            AttrKey::RunId => "deck.run.id",
            AttrKey::ParentRunId => "deck.run.parent_id",
            AttrKey::PaneId => "deck.pane.id",
            AttrKey::Agent => "deck.agent",
            AttrKey::Model => "deck.model",
            AttrKey::Role => "deck.role",
            AttrKey::OrchestrationName => "deck.orchestration.name",
            AttrKey::OrchestrationId => "deck.orchestration.id",
            AttrKey::Orchestrator => "deck.orchestrator",
            AttrKey::InstructionsCommit => "deck.instructions.commit",
            AttrKey::RepositoryName => "vcs.repository.name",
            AttrKey::BranchName => "vcs.ref.head.name",
            AttrKey::InvokingSkill => "deck.invoking_skill",
            AttrKey::IssueNumber => "deck.issue.number",
            AttrKey::PrNumber => "deck.pr.number",
            AttrKey::PrNumbers => "deck.pr.numbers",
            AttrKey::EndReason => "deck.run.end_reason",
            AttrKey::ExitCode => "deck.run.exit_code",
            AttrKey::InterventionsCount => "deck.interventions.count",
            AttrKey::StatusChangesCount => "deck.status_changes.count",
            AttrKey::Status => "deck.status",
            AttrKey::StatusFrom => "deck.status.from",
            AttrKey::StatusTo => "deck.status.to",
            AttrKey::InterventionKind => "deck.intervention.kind",
            AttrKey::OperationProgram => "deck.operation.program",
            AttrKey::OperationWord => "deck.operation.word",
            AttrKey::OperationCommands => "deck.operation.commands",
            AttrKey::OperationWrappedProgram => "deck.operation.wrapped.program",
            AttrKey::OperationWrappedWord => "deck.operation.wrapped.word",
            AttrKey::OperationDeclined => "deck.operation.declined",
            AttrKey::OperationDeclinedSyntax => "deck.operation.declined.syntax",
            AttrKey::OperationEnd => "deck.operation.end",
            AttrKey::OperationsCount => "deck.operations.count",
            AttrKey::SkillName => "deck.skill.name",
            AttrKey::SkillsCount => "deck.skills.count",
            AttrKey::CiFrom => "deck.ci.from",
            AttrKey::CiTo => "deck.ci.to",
            AttrKey::CiResult => "deck.ci.result",
            AttrKey::CiChecksPassing => "deck.ci.checks.passing",
            AttrKey::CiChecksFailing => "deck.ci.checks.failing",
            AttrKey::CiChecksSkipped => "deck.ci.checks.skipped",
            AttrKey::CiRoundsCount => "deck.ci.rounds.count",
            AttrKey::CiFailuresCount => "deck.ci.failures.count",
            AttrKey::AgentSource => "deck.agent.source",
            AttrKey::DispatchName => "deck.dispatch.name",
            AttrKey::WorkId => "deck.work.id",
            AttrKey::HandoffId => "deck.handoff.id",
            AttrKey::HandoffWorkerRunId => "deck.handoff.worker.run.id",
            AttrKey::HandoffOutcome => "deck.handoff.outcome",
            AttrKey::HandoffUndeliverableReason => "deck.handoff.undeliverable.reason",
            AttrKey::HandoffsUncorrelatedCount => "deck.handoffs.uncorrelated.count",
            AttrKey::DaemonMemoryRss => "deck.daemon.memory.rss",
            AttrKey::DaemonRunsOpen => "deck.daemon.runs.open",
            AttrKey::HookLatencyCount => "deck.daemon.hook_latency.count",
            AttrKey::HookLatencyP50 => "deck.daemon.hook_latency.p50_ms",
            AttrKey::HookLatencyP95 => "deck.daemon.hook_latency.p95_ms",
            AttrKey::HookLatencyMax => "deck.daemon.hook_latency.max_ms",
            AttrKey::AttachLatencyCount => "deck.daemon.attach_latency.count",
            AttrKey::AttachLatencyP50 => "deck.daemon.attach_latency.p50_ms",
            AttrKey::AttachLatencyP95 => "deck.daemon.attach_latency.p95_ms",
            AttrKey::AttachLatencyMax => "deck.daemon.attach_latency.max_ms",
            AttrKey::SpansDropped => "deck.telemetry.spans.dropped",
            AttrKey::LogTarget => "deck.log.target",
            AttrKey::CodeFilePath => "code.file.path",
            AttrKey::CodeLineNumber => "code.line.number",
            AttrKey::LogFields => "deck.log.fields",
            AttrKey::LogsDropped => "deck.telemetry.logs.dropped",
            AttrKey::Accounting(key) => key.as_str(),
        }
    }

    /// Whether `key` is one the deck may emit.
    #[cfg(test)]
    pub fn is_allowed(key: &str) -> bool {
        AttrKey::ALL.iter().any(|k| k.as_str() == key)
            || accounting::AccountingKey::ALL
                .iter()
                .any(|k| k.as_str() == key)
    }
}

/// The current wall-clock time as nanoseconds since the Unix epoch, the unit
/// every OTLP timestamp uses. A clock before the epoch reads as `0`.
pub fn now_unix_nanos() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #1981 M6: `deck.dispatch.name` comes from the deck's record of
    /// dispatched units, as the unit was named — a name longer than its pane
    /// id and branch can hold, whose slug differs from it — for the single
    /// unit's own generation and for every role of an orchestration unit, and
    /// for no other generation.
    #[test]
    fn a_runs_dispatch_name_is_the_registrys_exact_name() {
        use crate::dispatched_units::{Dispatcher, NewUnit, UnitKind, slug_of};
        let registry = crate::agent_pty::AgentPtyRegistry::new();
        let single = "Fix: the Very Long unit name — with spaces, punctuation and more than \
                      sixty-four bytes, which no pane id keeps whole";
        let team = "Team UNIT #2";
        assert_ne!(slug_of(single), single);
        assert_ne!(slug_of(team), team);
        for (name, kind) in [
            (
                single,
                UnitKind::Single {
                    pane_id: "sched-dispatch-fix-the-very-long-0".into(),
                    agent_id: "a1".into(),
                },
            ),
            (
                team,
                UnitKind::Orchestration {
                    orchestration_id: "orch-7".into(),
                    name: "tdd".into(),
                    terminal_pane_id: "sched-dispatch-team-unit-2-0".into(),
                    terminal_agent_id: "a2".into(),
                },
            ),
        ] {
            registry.dispatched_units().register(NewUnit {
                name: name.into(),
                worktree: format!("/w/{}", slug_of(name)).into(),
                branch: format!("agent/dispatch-{}", slug_of(name)),
                clone_dir: "/w".into(),
                dispatcher: Dispatcher {
                    pane_id: "p0".into(),
                    agent_id: "a0".into(),
                },
                kind,
                dispatched_at_ms: 1,
                existing_dir: false,
            });
        }
        let run = |pane: &str, agent: &str, orchestration: Option<&str>| tracker::RunGeneration {
            run_id: "r".into(),
            pane_id: pane.into(),
            agent_id: Some(agent.into()),
            orchestration_id: orchestration.map(str::to_string),
        };
        assert_eq!(
            dispatch_name(
                &registry,
                &run("sched-dispatch-fix-the-very-long-0", "a1", None)
            )
            .as_deref(),
            Some(single)
        );
        assert_eq!(
            dispatch_name(&registry, &run("any-role-pane", "a9", Some("orch-7"))).as_deref(),
            Some(team),
            "every role of the orchestration"
        );
        assert_eq!(
            dispatch_name(
                &registry,
                &run("sched-dispatch-fix-the-very-long-0", "a-next", None)
            ),
            None,
            "another generation of the pane is not the unit"
        );
        assert_eq!(dispatch_name(&registry, &run("p5", "a5", None)), None);
    }

    #[test]
    fn the_end_reason_follows_shutdown_then_registration() {
        assert_eq!(end_reason(true, true), EndReason::DaemonShutdown);
        assert_eq!(end_reason(true, false), EndReason::DaemonShutdown);
        assert_eq!(end_reason(false, true), EndReason::Exited);
        assert_eq!(end_reason(false, false), EndReason::Closed);
    }

    #[test]
    fn the_seams_do_nothing_when_telemetry_is_off() {
        agent_exited(None, Some("p1"), "a1", false, true, || {
            panic!("the exit status is not asked with telemetry off")
        });
        observe_pane_input(None, true, "p1", b"x");
        commit_spawn(None);
    }

    /// The handler installed for `sig` right now: `SIG_DFL` until something in
    /// this process registers a listener for it.
    #[cfg(unix)]
    fn disposition(sig: libc::c_int) -> libc::sighandler_t {
        // SAFETY: a null `act` only reads the current action into `old`.
        unsafe {
            let mut old: libc::sigaction = std::mem::zeroed();
            assert_eq!(libc::sigaction(sig, std::ptr::null(), &mut old), 0);
            old.sa_sigaction
        }
    }

    fn exporting_env() -> config::EnvMap {
        config::EnvMap::from([(
            "OTEL_EXPORTER_OTLP_ENDPOINT".to_string(),
            "http://127.0.0.1:9".to_string(),
        )])
    }

    /// Starting telemetry, exporting, leaves both stop signals' disposition
    /// as it found it: only the daemon's own watch decides what a stop signal
    /// does.
    #[cfg(unix)]
    #[tokio::test]
    async fn starting_for_the_daemon_installs_no_signal_handler() {
        let before = (disposition(libc::SIGTERM), disposition(libc::SIGINT));
        let (event_tx, _) = tokio::sync::broadcast::channel(8);
        let registry = crate::agent_pty::AgentPtyRegistry::new();
        let dir = tempfile::tempdir().unwrap();
        let telemetry = start_from(
            &exporting_env(),
            dir.path().to_path_buf(),
            None,
            &event_tx,
            &registry,
        );
        assert!(telemetry.is_exporting());
        assert_eq!(
            (disposition(libc::SIGTERM), disposition(libc::SIGINT)),
            before
        );
    }

    /// PRD #1858: a daemon that ends without reading its runs' usage files —
    /// crashed, or killed — leaves them, and the next daemon to start on the
    /// same state directory removes them before it has a run of its own.
    ///
    /// A plain test with a runtime of its own, entered, rather than an async
    /// one: its file work then runs on the test's thread, outside any task.
    #[cfg(unix)]
    #[test]
    fn a_crashed_daemons_usage_files_go_when_the_next_one_starts() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let dir = tempfile::tempdir().unwrap();
        let (event_tx, _) = tokio::sync::broadcast::channel(8);
        let registry = crate::agent_pty::AgentPtyRegistry::new();
        let crashed = start_from(
            &exporting_env(),
            dir.path().to_path_buf(),
            None,
            &event_tx,
            &registry,
        );
        let mut opts = crate::agent_pty::SpawnOptions {
            agent_type: Some(crate::event::AgentType::Pi),
            ..Default::default()
        };
        let run = prepare_spawn(
            Some(Arc::clone(&crashed)),
            Some("p1"),
            "a1",
            &mut opts,
            None,
            AgentHost::Daemon,
        )
        .expect("a prepared run");
        let file = opts
            .env
            .iter()
            .rev()
            .find(|(k, _)| k == accounting::usage_file::USAGE_FILE_ENV)
            .map(|(_, v)| std::path::PathBuf::from(v))
            .unwrap();
        commit_spawn(Some(run));
        assert!(file.is_file());
        // The crash: the daemon never ends the run nor shuts down, and its
        // process ends, which closes the descriptor holding its usage lease.
        let lease = crashed.usage_lease_fd().expect("a usage lease");
        std::mem::forget(crashed);
        // SAFETY: the descriptor belongs to the leaked handle, which never
        // closes it.
        unsafe { libc::close(lease) };
        let registry = crate::agent_pty::AgentPtyRegistry::new();
        let next = start_from(
            &exporting_env(),
            dir.path().to_path_buf(),
            None,
            &event_tx,
            &registry,
        );
        assert!(!file.exists(), "left over after a restart");
        runtime.block_on(next.shutdown(std::time::Duration::from_millis(100)));
    }

    /// A Devin configuration a crashed or SIGKILLed daemon left behind is
    /// removed when the next one starts, exporting or not; nothing else in the
    /// directory is touched, nor, on Unix, a file whose Devin still runs.
    #[tokio::test]
    async fn starting_for_the_daemon_removes_leftover_devin_configs() {
        // A process that has exited; its id may be reused before the sweep,
        // which fails the test rather than passing it wrongly.
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let dead = child.id();
        child.wait().unwrap();
        for env in [config::EnvMap::new(), exporting_env()] {
            let dir = tempfile::tempdir().unwrap();
            let leftovers = [
                format!("devin-{}-{dead}.json", "0123456789abcdef".repeat(2)),
                format!("devin-{}-{dead}.json", span::new_run_id()),
            ]
            .map(|n| dir.path().join(n));
            #[cfg(unix)]
            let live = [format!("devin-{}-1.json", span::new_run_id())];
            #[cfg(not(unix))]
            let live: [String; 0] = [];
            let kept = [
                "devin-notes.txt",
                "other.json",
                "devin.json",
                "devin-run-1.json",
                "devin-0123456789ABCDEF0123456789abcdef.json",
                "devin-0123456789abcdef0123456789abcde.json",
                "devin-0123456789abcdef0123456789abcdef.json",
            ]
            .map(|n| dir.path().join(n));
            let kept: Vec<_> = kept
                .into_iter()
                .chain(live.iter().map(|n| dir.path().join(n)))
                .collect();
            for path in leftovers.iter().chain(&kept) {
                std::fs::write(path, "{}").unwrap();
            }
            std::fs::create_dir(dir.path().join("devin-dir.json")).unwrap();
            let (event_tx, _) = tokio::sync::broadcast::channel(8);
            let registry = crate::agent_pty::AgentPtyRegistry::new();
            let telemetry = start_from(&env, dir.path().to_path_buf(), None, &event_tx, &registry);
            for path in &leftovers {
                assert!(!path.exists(), "left over: {}", path.display());
            }
            for path in &kept {
                assert!(path.exists(), "removed: {}", path.display());
            }
            assert!(dir.path().join("devin-dir.json").is_dir());
            telemetry
                .shutdown(std::time::Duration::from_millis(100))
                .await;
        }
        let (event_tx, _) = tokio::sync::broadcast::channel(8);
        let registry = crate::agent_pty::AgentPtyRegistry::new();
        let missing = tempfile::tempdir().unwrap().path().join("absent");
        start_from(&exporting_env(), missing, None, &event_tx, &registry);
    }

    /// Scenario: Start the daemon with telemetry off and on and inspect its launch shims and an ordinary Codex spawn's PATH. Shims are installed in both cases and an ordinary spawn gets the shim first on its PATH in both (PRD #1790 PR C), told to add nothing only when telemetry is off.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_shim_is_always_written_and_first_on_every_ordinary_spawns_path() {
        let mut on = exporting_env();
        on.insert("PATH".into(), "/usr/bin".into());
        let off: config::EnvMap = [("PATH".to_string(), "/usr/bin".to_string())].into();
        for (env, enabled) in [(off, false), (on, true)] {
            let dir = tempfile::tempdir().unwrap();
            let (event_tx, _) = tokio::sync::broadcast::channel(8);
            let registry = crate::agent_pty::AgentPtyRegistry::new();
            let telemetry = start_from(
                &env,
                dir.path().to_path_buf(),
                Some("/opt/deck"),
                &event_tx,
                &registry,
            );
            let shim = dir.path().join(shim::DIR_NAME);
            for program in ["claude", "codex", "devin"] {
                assert!(
                    shim.join(program).is_file(),
                    "missing {program} shim, telemetry enabled={enabled}"
                );
            }
            let mut opts = crate::agent_pty::SpawnOptions {
                command: Some("codex"),
                env: crate::test_isolation::pin_unreachable_endpoints(Vec::new()),
                ..Default::default()
            };
            let run = prepare_spawn(
                registry.telemetry(),
                Some("p1"),
                "a1",
                &mut opts,
                None,
                AgentHost::Daemon,
            );
            assert_eq!(run.is_some(), enabled);
            let last = |key: &str| {
                opts.env
                    .iter()
                    .rev()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.clone())
            };
            let daemon_path = if enabled {
                "/usr/bin".to_string()
            } else {
                std::env::var("PATH").unwrap()
            };
            assert_eq!(
                last("PATH"),
                Some(format!("{}:{daemon_path}", shim.display())),
                "telemetry enabled={enabled}"
            );
            assert_eq!(
                last(crate::launch_mark::SHIM_PASSTHROUGH_ENV).as_deref(),
                Some(if enabled { "" } else { "1" }),
                "the shim adds nothing only without a run"
            );
            telemetry
                .shutdown(std::time::Duration::from_millis(100))
                .await;
        }
    }

    /// Issue #1902: a daemon that inherited another deck's run id hands each
    /// agent it starts a run for that run's own id, shim or no shim, and a
    /// blank one to an agent it starts no run for — telemetry off, or no pane
    /// id — unless the spawn sets its own. The last value for a variable in
    /// the spawn's environment is the one the agent gets.
    #[tokio::test]
    async fn an_agent_gets_its_own_run_id_and_never_an_inherited_one() {
        const INHERITED: &str = "0123456789abcdef0123456789abcdef";
        fn run_id(opts: &crate::agent_pty::SpawnOptions<'_>) -> Option<String> {
            opts.env
                .iter()
                .rev()
                .find(|(k, _)| k == shim::RUN_ID_ENV)
                .map(|(_, v)| v.clone())
        }
        let daemon_env = |on: bool| {
            let mut env = if on {
                exporting_env()
            } else {
                config::EnvMap::new()
            };
            env.insert("PATH".into(), "/usr/bin".into());
            env.insert(shim::RUN_ID_ENV.into(), INHERITED.into());
            env
        };
        // Telemetry on: with the shim (Unix only writes one) and without it.
        let decks: &[Option<&str>] = if cfg!(unix) {
            &[Some("/opt/deck"), None]
        } else {
            &[None]
        };
        for &deck in decks {
            let dir = tempfile::tempdir().unwrap();
            let (event_tx, _) = tokio::sync::broadcast::channel(8);
            let registry = crate::agent_pty::AgentPtyRegistry::new();
            let telemetry = start_from(
                &daemon_env(true),
                dir.path().to_path_buf(),
                deck,
                &event_tx,
                &registry,
            );
            assert_eq!(dir.path().join(shim::DIR_NAME).exists(), deck.is_some());
            let mut ids = Vec::new();
            for pane in ["p1", "p2"] {
                let mut opts = crate::agent_pty::SpawnOptions {
                    command: Some("codex"),
                    env: crate::test_isolation::pin_unreachable_endpoints(Vec::new()),
                    ..Default::default()
                };
                let run = prepare_spawn(
                    registry.telemetry(),
                    Some(pane),
                    "a1",
                    &mut opts,
                    None,
                    AgentHost::Daemon,
                )
                .unwrap_or_else(|| panic!("no run, shim {deck:?}"));
                let id = run_id(&opts).unwrap();
                assert!(launch::is_run_id(&id), "{id:?}, shim {deck:?}");
                assert_ne!(id, INHERITED, "shim {deck:?}");
                assert!(
                    run.env
                        .iter()
                        .any(|(k, v)| k == shim::RUN_ID_ENV && *v == id),
                    "the run's own id, shim {deck:?}"
                );
                assert_eq!(
                    opts.env.iter().any(|(k, _)| k == "PATH"),
                    deck.is_some(),
                    "PATH changes only for the shim"
                );
                ids.push(id);
            }
            assert_ne!(ids[0], ids[1], "each spawn its own run");
            // A spawn with no pane id gets no run, so no id either.
            let mut opts = crate::agent_pty::SpawnOptions::default();
            assert!(
                prepare_spawn(
                    registry.telemetry(),
                    None,
                    "a1",
                    &mut opts,
                    None,
                    AgentHost::Daemon
                )
                .is_none()
            );
            assert_eq!(run_id(&opts).as_deref(), Some(""));
            telemetry
                .shutdown(std::time::Duration::from_millis(100))
                .await;
        }
        // Telemetry off: no run, and the inherited id is blanked rather than
        // passed through; an id the spawn sets itself is kept as it is.
        let dir = tempfile::tempdir().unwrap();
        let (event_tx, _) = tokio::sync::broadcast::channel(8);
        let registry = crate::agent_pty::AgentPtyRegistry::new();
        let telemetry = start_from(
            &daemon_env(false),
            dir.path().to_path_buf(),
            Some("/opt/deck"),
            &event_tx,
            &registry,
        );
        assert!(registry.telemetry().is_none());
        let mut opts = crate::agent_pty::SpawnOptions::default();
        assert!(
            prepare_spawn(
                registry.telemetry(),
                Some("p1"),
                "a1",
                &mut opts,
                None,
                AgentHost::Daemon
            )
            .is_none()
        );
        // PRD #1858: an inherited usage file is blanked the same way.
        let usage_file = (
            accounting::usage_file::USAGE_FILE_ENV.to_string(),
            String::new(),
        );
        // A run nested in an inherited one, and the lease a nested usage file
        // is named with, are blanked with it.
        let blank = |key: &str| (key.to_string(), String::new());
        let nested_blanks = [
            blank(nested::USAGE_LEASE_ENV),
            blank(nested::INSIDE_RUN_ENV),
            blank(nested::PARENT_RUN_ID_ENV),
        ];
        // PRD #1790 PR C: with no run the spawn also carries the shim's
        // pass-through switch and, on Unix with the shim installed, a `PATH`
        // with the shim first; neither is an id, so they are read apart.
        let ids = |env: &[(String, String)]| -> Vec<(String, String)> {
            assert!(
                env.contains(&(
                    crate::launch_mark::SHIM_PASSTHROUGH_ENV.to_string(),
                    "1".to_string()
                )),
                "{env:?}"
            );
            env.iter()
                .filter(|(k, _)| k != crate::launch_mark::SHIM_PASSTHROUGH_ENV && k != "PATH")
                .cloned()
                .collect()
        };
        assert_eq!(
            ids(&opts.env),
            [
                [
                    (shim::RUN_ID_ENV.to_string(), String::new()),
                    usage_file.clone()
                ]
                .as_slice(),
                &nested_blanks
            ]
            .concat()
        );
        let own = [(shim::RUN_ID_ENV.to_string(), "mine".to_string())];
        let mut opts = crate::agent_pty::SpawnOptions {
            env: own.to_vec(),
            ..Default::default()
        };
        assert!(
            prepare_spawn(
                registry.telemetry(),
                Some("p1"),
                "a1",
                &mut opts,
                None,
                AgentHost::Daemon
            )
            .is_none()
        );
        assert_eq!(
            ids(&opts.env),
            [[own[0].clone(), usage_file].as_slice(), &nested_blanks].concat()
        );
        telemetry
            .shutdown(std::time::Duration::from_millis(100))
            .await;
    }

    /// What [`prepare_spawn`] sets for an agent that then runs in Substrate,
    /// as its sandbox is given it: of the telemetry variables, its run's id.
    /// The rest name files and programs of this machine (the usage file and
    /// its lease, the launch shim's marks, `PATH`) or hold the collector's
    /// endpoint and headers, and none of them leaves it, with telemetry
    /// exporting and without a run alike.
    #[tokio::test]
    async fn a_sandbox_is_given_its_runs_id_and_no_other_telemetry_variable() {
        let (telemetry, registry) = exporting_registry();
        for host in [AgentHost::Remote, AgentHost::Daemon] {
            let mut opts = crate::agent_pty::SpawnOptions {
                command: Some("claude"),
                env: crate::test_isolation::pin_unreachable_endpoints(Vec::new()),
                ..Default::default()
            };
            let run = prepare_spawn(
                registry.telemetry(),
                Some("p1"),
                "a1",
                &mut opts,
                None,
                host,
            )
            .expect("telemetry exports, so the pane gets a run");
            let prepared: Vec<_> = opts.env.iter().chain(&run.env).cloned().collect();
            for key in [
                accounting::usage_file::USAGE_FILE_ENV,
                nested::USAGE_LEASE_ENV,
                nested::INSIDE_RUN_ENV,
                nested::PARENT_RUN_ID_ENV,
                crate::launch_mark::SHIM_PASSTHROUGH_ENV,
                config::OTEL_RESOURCE_ATTRIBUTES,
            ] {
                assert!(
                    prepared.iter().any(|(k, _)| k == key),
                    "{key}: {prepared:?}"
                );
            }
            let sent = crate::agent_pty::remote_pane_env(&prepared);
            assert!(!sent.is_empty());
            assert!(
                sent.iter()
                    .all(|(k, v)| k == shim::RUN_ID_ENV && launch::is_run_id(v)),
                "{sent:?}"
            );
        }
        let mut opts = crate::agent_pty::SpawnOptions::default();
        assert!(
            prepare_spawn(None, Some("p1"), "a1", &mut opts, None, AgentHost::Remote).is_none()
        );
        assert_eq!(
            crate::agent_pty::remote_pane_env(&opts.env),
            [(shim::RUN_ID_ENV.to_string(), String::new())]
        );
        telemetry
            .shutdown(std::time::Duration::from_millis(100))
            .await;
    }

    fn exporting_registry() -> (Arc<Telemetry>, Arc<crate::agent_pty::AgentPtyRegistry>) {
        let (event_tx, _) = tokio::sync::broadcast::channel(8);
        let registry = Arc::new(crate::agent_pty::AgentPtyRegistry::new());
        let dir = tempfile::tempdir().unwrap();
        let telemetry = start_from(
            &exporting_env(),
            dir.path().to_path_buf(),
            None,
            &event_tx,
            &registry,
        );
        (telemetry, registry)
    }

    /// A teardown a stop client is timing — a signal, `StopDaemon`,
    /// `KIND_SHUTDOWN` — marks when it began, through the inventory every
    /// draining path logs first, so the final flush fits that client's
    /// window. A restart and a lost attach socket leave the flush its own
    /// budget: Qodo's case, where a restart's flush was cut short.
    #[tokio::test]
    async fn a_timed_teardown_marks_when_it_began_and_a_restart_does_not() {
        for cause in ["signal", "stop-daemon", "shutdown-frame"] {
            let (telemetry, registry) = exporting_registry();
            let state: crate::state::SharedState = Default::default();
            let before = std::time::Instant::now();
            crate::daemon_stop::log_teardown_inventory(&state, &registry, cause).await;
            let began = telemetry.teardown_began_at().expect(cause);
            assert!(
                began >= before && began <= std::time::Instant::now(),
                "{cause}"
            );
        }
        for cause in UNTIMED_TEARDOWNS {
            let (telemetry, registry) = exporting_registry();
            let state: crate::state::SharedState = Default::default();
            crate::daemon_stop::log_teardown_inventory(&state, &registry, cause).await;
            assert_eq!(telemetry.teardown_began_at(), None, "{cause}");
        }
        teardown_began(None, "signal");
    }

    /// The untimed causes are spelled as the daemon spells them, so a
    /// renamed cause cannot quietly turn a restart back into a timed stop.
    #[test]
    fn the_untimed_teardowns_are_causes_the_daemon_names() {
        let sources = [
            include_str!("../daemon.rs"),
            include_str!("../daemon_protocol.rs"),
            include_str!("../attach_recovery.rs"),
        ];
        let named: Vec<&str> = sources
            .iter()
            .flat_map(|src| src.split("log_teardown_inventory(").skip(1))
            .filter_map(|call| call.split(')').next()?.split('"').nth(1))
            .collect();
        for cause in UNTIMED_TEARDOWNS {
            assert!(named.contains(&cause), "{cause} not among {named:?}");
        }
        for cause in ["signal", "stop-daemon", "shutdown-frame"] {
            assert!(named.contains(&cause), "{cause} not among {named:?}");
        }
    }

    #[test]
    fn every_key_is_listed_once_and_named_uniquely() {
        let names: std::collections::HashSet<_> = AttrKey::ALL.iter().map(|k| k.as_str()).collect();
        assert_eq!(names.len(), AttrKey::ALL.len());
        for key in AttrKey::ALL {
            assert!(AttrKey::is_allowed(key.as_str()));
        }
        assert!(!AttrKey::is_allowed("deck.cwd"));
    }
}
