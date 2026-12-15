mod agent_permission;
mod agent_view;
// PRD #211: the Antigravity experimental notice, the TUI's in the desktop's dialog.
mod antigravity_notice;
mod appearance;
mod daemon_bridge;
mod deck_list_watch;
mod decks;
// Issue #2664 follow-up: the name the app shows, apart from its files' name.
mod display_name;
mod dto;
mod endpoint_test;
// Tests only: the shared endpoint-validation table, read from here and from
// `desktop/src/lib/endpoints.test.ts`. No item outside `#[cfg(test)]`, so it
// adds nothing to a normal build.
#[cfg(test)]
mod endpoint_field_parity;
mod endpoint_tunnels;
// Tests only: the lock and restoring guard every test that writes the
// process-global experimental flag shares. No item outside `#[cfg(test)]`.
#[cfg(test)]
mod features_lock;
mod generation;
mod interrupted_work;
// The local deck's address, read in one place so the tests have one seam to move
// it with instead of the process-wide environment variable (issue #1078).
mod local_deck;
// PRD #802 — the two validating newtypes the `[voice]` stages store their
// service coordinates in. A module of its own rather than one under `voice`
// for `secrets`' reason: `ALLOWED_FIELD_TYPES` refuses a `String` in any
// settings struct, so the next feature that needs to store an endpoint uses
// these rather than inventing a second answer.
mod model_service;
/// PRD #1401: the in-app pull request browser.
mod pr_browser;
// PRD #802 M4 — the credential seam PRD #803 M5 named, over the OS keychain.
// Not voice-specific, so it is a module of its own rather than one under
// `voice`: the rule it serves is #803's and any later feature needing a
// credential uses the same store.
mod secrets;
// Tests only: the counted sweep that keeps `dto::DeckScope` from decaying into
// a convention (issue #1116). No item outside `#[cfg(test)]`, so it adds
// nothing to a normal build.
// Tests only: the held client's acting requests against a replaced daemon
// (PRD #1666 part 2).
#[cfg(all(test, unix))]
mod request_admission_tests;
// Tests only: an action on an agent reaches the daemon process that listed it,
// never a same-build restart that reuses the id (PRD #1666 part 2).
#[cfg(all(test, unix))]
mod restart_binding_tests;
#[cfg(test)]
mod selection_capture;
mod selection_saves;
// Issue #1635: noticing a newer release and upgrading this machine's copies
// (the app and the CLI beside it) on the root crate's shared core.
mod self_upgrade;
mod settings;
mod star_prompt;
mod substrate;
mod terminal;
mod trust_review;
// PRD #1487 M5: the Upgrade action and the local Replace daemon, on the root
// crate's shared upgrade procedure.
mod upgrade;
mod upgrade_all;
// Tests only: binding the production attach server's listener without the
// process-umask flip (issue #1078).
#[cfg(all(test, unix))]
mod test_listener;
// PRD #802 — the voice command table, its Rust-side consumers, the microphone
// and the transcription seam.
//
// `pub` rather than private because most of it still has no in-crate consumer:
// M6 owns the surface. M7 gave part of it one — the four `desktop_voice_*`
// commands below are the IPC seam the panel will drive.
pub mod voice;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use dot_agent_deck::agent_pty::{
    DOT_AGENT_DECK_PANE_ID, TabMembership, is_valid_display_name, mint_orchestration_id,
};
use dot_agent_deck::authoring_seeds::AuthoringKind;
use dot_agent_deck::daemon_client::{
    ClientError, DaemonClient, Endpoint, EventSubscription, GatedQuery, Incarnation,
    LastCommandKeeper, StartAgentOptions,
};
use dot_agent_deck::daemon_protocol::unsaved_work_in;
use dot_agent_deck::daemon_stop::{StopError, StopOutcome, WireStopOutcome, run_daemon_stop};
use dot_agent_deck::event::{AgentType, BroadcastMsg, PreparedOrchestration, ProjectRole};
use tauri::ipc::{Channel, Response};
use tauri::{AppHandle, Emitter, Manager, State, Webview};

use crate::agent_view::{AgentView, RECONCILE_INTERVAL};
use crate::daemon_bridge::{DaemonLinks, bootstrap, get_snapshot, snapshot_with};
use crate::dto::{
    BootstrapOptions, ConnectionStatus, DesktopAction, DesktopActionError, DesktopActionResult,
    DesktopAgentOption, DesktopDirectoryListing, DesktopListingOptions, DesktopNewAgentOptions,
    DesktopNewAgentOrchestrations, DesktopSnapshot, TerminalAttachResult, desktop_agent_registry,
    map_resolved_project, mint_desktop_pane_id, safe_message, validate_agent_id,
    validate_dimensions, validate_pasted_project_path, validate_start_fields,
};
use crate::secrets::{
    KeychainSecretStore, Secret, SecretError, SecretId, SecretStatus, SecretStore,
};
use crate::settings::DesktopSettings;
use crate::terminal::DesktopState;

const WATCH_RETRY_DELAY: Duration = Duration::from_secs(1);
/// How long posting the coordinator prompt to the start role's inbox may take
/// to answer before the launch reports it as failed.
const COORDINATOR_DELIVERY_RPC_TIMEOUT: Duration = Duration::from_secs(4);
/// How long the post-failure lookup of a role's start may take.
const ROLE_RECONCILE_RPC_TIMEOUT: Duration = Duration::from_secs(2);

/// Minimum spacing between full-snapshot refreshes driven by the daemon event
/// stream.
///
/// Every hook event used to trigger its own `get_snapshot()` — a `ListAgents`
/// round-trip over the daemon socket — plus a full snapshot serialization
/// across the Tauri IPC bridge and a re-render of the whole deck. A busy agent
/// emits hook events continuously, so with several agents running the webview
/// spent its time re-rendering instead of painting terminals.
///
/// Refreshes are coalesced instead: events that arrive inside the window are
/// absorbed by the next refresh, because `get_snapshot()` always reads current
/// state (latest-wins, never a stale replay). This mirrors the single-slot
/// resize coalescing the terminal bridge already uses.
const SNAPSHOT_COALESCE_INTERVAL: Duration = Duration::from_millis(150);

/// PRD #819 M6: the launch preparation, performed **by the daemon**.
///
/// What this replaced was `validate_orchestration_against_project` plus
/// `prepare_orchestration_launch`: a `load_project_config` against the desktop's own
/// filesystem, and a `prepare_orchestrator_prompt` that created a directory and
/// wrote a file there. Against a remote daemon both read and wrote the WRONG
/// machine, and neither errored — the launch validated against a config no agent
/// would ever see and published the coordinator context where no agent would
/// ever read it. That is the defect PRD #819 exists to remove.
///
/// **The ordering inverts here, deliberately.** The comment this displaced said
/// "preparing the file first keeps a context-write failure atomic", and that
/// claim was only ever available because the write was local. The daemon is the
/// party that can actually make resolve-and-publish atomic, so it does: one
/// validated config snapshot, resolve, compose, publish, then answer. A
/// preparation that fails answers with a refusal and starts nothing, because
/// nothing here starts anything — the spawn is the caller's next step.
///
/// Returns the daemon's preparation, whose `path` is the canonical spelling the
/// spawn must use, whose `roles` are the orchestration's in its own order, and
/// whose `prompt` is the one-liner the coordinator receives.
///
/// Against a deck older than issue #1233 the call is deliberately NOT under a
/// client-side deadline (PRD #1223 audit V1): such a deck resolves, composes,
/// issues the token and publishes the coordinator context on its blocking
/// pool, and dropping this future cannot stop that, so a preparation reported
/// here as timed out would still publish afterwards, possibly over a retry's
/// context. A preparation is waited out there instead.
async fn prepare_orchestration_launch<D: OrchestrationDaemon + Sync>(
    daemon: &D,
    name: &str,
    cwd: &str,
    config_revision: Option<&str>,
) -> Result<PreparedOrchestration, String> {
    let prepare = daemon.prepare_orchestration(cwd, name, config_revision);
    // Issue #1233 item 4: bounded only against a deck that owns a deadline of
    // its own (`prepare-deadline`). That deck answers first, and a preparation
    // it did not finish in time is withdrawn rather than published late, so
    // giving up here cannot leave a context behind that a retry would race.
    // An older deck gets no such promise, so it is still waited out — see
    // `start_orchestration_action` for what dropping its future would cost.
    let prepared = if daemon.bounds_preparation() {
        crate::daemon_bridge::bounded_reply("PrepareOrchestration", prepare).await?
    } else {
        prepare.await?
    };
    // Both are `#[serde(default)]` response fields, so an absent one decodes to
    // the empty string rather than failing to parse. Empty means "this daemon
    // did not report it", and neither is something this client may invent: the
    // path would reintroduce the spelling bug the canonical answer exists to
    // close, and the prompt names a project-state file only the daemon wrote.
    if prepared.path.is_empty() {
        return Err(
            "the daemon prepared the orchestration but reported no canonical project path; refusing to spawn against an unconfirmed directory, so nothing was started"
                .into(),
        );
    }
    if prepared.prompt.trim().is_empty() {
        return Err(
            "the daemon prepared the orchestration but reported no orchestrator prompt; the context would never be read, so nothing was started"
                .into(),
        );
    }
    Ok(prepared)
}

/// PRD #819 audit fix: turn a **withheld** `prepare-orchestration` into the
/// outcome it actually is, rather than letting the launch fail on
/// `DaemonCapabilities::prepare_orchestration_spelling`'s uniform withhold
/// sentence.
///
/// The daemon strikes both spellings of the prepare verb (`prepare-orchestration`
/// and its legacy `prepare-workflow`, issue #1045) from `DAEMON_CAPABILITIES`
/// where the
/// publish cannot deliver the owner-only guarantee it documents — the mode
/// bits, the `O_NOFOLLOW | O_DIRECTORY` open and the group/other-write refusal
/// are all Unix, and the constant is `#[cfg(not(unix))]`-narrowed to the two
/// read-only verbs. It also refuses the verb outright there, with
/// `unsupported-platform`; but a client that gates on the capability never
/// reaches that refusal, so without this the *only* thing the user would see is
/// a sentence about capability advertisement.
///
/// The inference is narrow on purpose, and each clause is load-bearing:
///
/// * the caller has already passed `require_compatible`, so this daemon speaks
///   **this exact** `PROTOCOL_VERSION` — an older daemon, which advertises
///   nothing, is not what is being classified here;
/// * `is_advertised()` excludes the unadvertised case, which stays with the
///   generic sentence because "we know nothing about this daemon's verbs" is a
///   different fact;
/// * `list-projects` must be present, because that is what a platform-narrowed
///   set looks like. A daemon advertising some other set entirely is not making
///   a statement about its platform, and gets the generic sentence too.
///
/// It carries the daemon's own `unsupported-platform` code so the webview has
/// one thing to recognise for one outcome, whichever side concluded it.
fn ensure_daemon_can_prepare(
    capabilities: Option<&dot_agent_deck::daemon_client::DaemonCapabilities>,
) -> Result<(), String> {
    use dot_agent_deck::daemon_protocol::{CAP_LIST_PROJECTS, PROJECT_ERR_UNSUPPORTED_PLATFORM};

    let Some(capabilities) = capabilities else {
        return Ok(());
    };
    if !capabilities.is_advertised()
        || capabilities.supports_prepare_orchestration()
        || !capabilities.supports(CAP_LIST_PROJECTS)
    {
        return Ok(());
    }
    Err(format!(
        "{PROJECT_ERR_UNSUPPORTED_PLATFORM}: this daemon offers the project verbs but cannot \
         prepare an orchestration, which is what a daemon does when its platform cannot give the \
         published orchestrator context an owner-only guarantee. Nothing was started. Activate this \
         orchestration from the TUI on that daemon's own host, or point the app at a daemon on a Unix \
         host."
    ))
}

#[allow(async_fn_in_trait)]
trait OrchestrationDaemon {
    /// PRD #819 M6: ask the daemon to resolve the project, compose the
    /// coordinator context and publish it. The only step of a launch that
    /// writes, and it happens on the daemon's filesystem rather than this one's.
    async fn prepare_orchestration(
        &self,
        cwd: &str,
        orchestration: &str,
        config_revision: Option<&str>,
    ) -> Result<PreparedOrchestration, String>;

    /// Issue #1233 item 4: whether this deck bounds a preparation itself and
    /// withdraws one it could not finish in time
    /// ([`dot_agent_deck::daemon_protocol::CAP_PREPARE_DEADLINE`]), which is what
    /// makes a client-side bound on the call safe.
    fn bounds_preparation(&self) -> bool;

    /// PRD #1223 M6: start one prepared role with the command its project
    /// config gives it, on the deck — `DaemonClient::start_prepared_role_placed`,
    /// which withholds (`Unsupported`, nothing sent) from a deck that does not
    /// advertise `prepared-role-command`. PRD #2662 M3: `runs_in` is the
    /// placement the preparation reported for the role, sent as the start's
    /// expected one; a Substrate role is refused, with nothing sent, by a deck
    /// that cannot place roles.
    async fn start_configured_role(
        &self,
        options: StartAgentOptions,
        prep_token: &str,
        runs_in: dot_agent_deck::daemon_protocol::RunsIn,
    ) -> Result<GatedQuery<String>, RoleStartFailure>;
    /// The agent type the deck recorded for `agent_id` at spawn — for a
    /// configured role, the role's resolved type. `None` when it recorded none.
    async fn launched_agent_type(&self, agent_id: &str) -> Result<Option<AgentType>, String>;
    /// Stop one role. [`StopHow::keep_worktree`] (issue #1958) keeps the dispatched
    /// worktree if this stop is the one that would remove it, and is refused
    /// with nothing sent by a deck that cannot keep.
    async fn stop_orchestration_agent(&self, agent_id: &str, how: StopHow) -> Result<(), String>;
    async fn reconcile_orchestration_agent(
        &self,
        pane_id: &str,
        orchestration_id: &str,
        timeout: Duration,
    ) -> Result<Option<String>, String>;
    /// PRD #1666 S5: post the coordinator prompt to the start role's inbox,
    /// bound to `expected_agent_id`. Answers the message id.
    async fn post_coordinator_prompt(
        &self,
        pane_id: &str,
        prompt: &str,
        expected_agent_id: &str,
        timeout: Duration,
    ) -> Result<String, String>;
    /// PRD #1666 part 2 (G-fix7): the daemon process this launch's handle is
    /// bound to ([`bind_launch`]), which mints every role id it learns — or
    /// [`Incarnation::UNNAMED`] for a handle bound to none.
    fn launch_incarnation(&self) -> Incarnation {
        Incarnation::UNNAMED
    }
}

impl OrchestrationDaemon for DaemonClient {
    fn launch_incarnation(&self) -> Incarnation {
        self.binding().cloned().unwrap_or_default()
    }

    async fn prepare_orchestration(
        &self,
        cwd: &str,
        orchestration: &str,
        config_revision: Option<&str>,
    ) -> Result<PreparedOrchestration, String> {
        // The desktop sends no task: the coordinator starts, reads its role
        // and waits for the user to type the task into its pane, as in the TUI.
        DaemonClient::prepare_orchestration(self, cwd, orchestration, "", config_revision)
            .await
            .map_err(|error| prepare_refusal_message(&error, orchestration))
    }

    fn bounds_preparation(&self) -> bool {
        daemon_bounds_preparation(self)
    }

    async fn start_configured_role(
        &self,
        options: StartAgentOptions,
        prep_token: &str,
        runs_in: dot_agent_deck::daemon_protocol::RunsIn,
    ) -> Result<GatedQuery<String>, RoleStartFailure> {
        self.start_prepared_role_placed(options, prep_token, runs_in)
            .await
            .map_err(RoleStartFailure::from_client)
    }

    async fn launched_agent_type(&self, agent_id: &str) -> Result<Option<AgentType>, String> {
        let records = crate::daemon_bridge::bounded_reply(
            "ListAgents for the orchestrator's agent type",
            self.list_agents(),
        )
        .await?;
        records
            .into_iter()
            .find(|record| record.id == agent_id)
            .map(|record| record.agent_type)
            .ok_or_else(|| {
                "the daemon no longer lists the orchestrator it just started".to_string()
            })
    }

    async fn stop_orchestration_agent(&self, agent_id: &str, how: StopHow) -> Result<(), String> {
        how.stop(self, agent_id)
            .await
            .map_err(|error| safe_message(error.to_string()))
    }

    async fn reconcile_orchestration_agent(
        &self,
        pane_id: &str,
        orchestration_id: &str,
        timeout: Duration,
    ) -> Result<Option<String>, String> {
        let records = match tokio::time::timeout(timeout, self.list_agents()).await {
            Ok(Ok(records)) => records,
            Ok(Err(error)) => return Err(safe_message(error.to_string())),
            Err(_) => return Err("orchestration spawn reconciliation RPC timed out".into()),
        };
        Ok(records
            .into_iter()
            .find(|record| {
                record.pane_id_env.as_deref() == Some(pane_id)
                    && matches!(
                        record.tab_membership.as_ref(),
                        Some(TabMembership::Orchestration {
                            orchestration_id: Some(record_orchestration_id),
                            ..
                        }) if record_orchestration_id == orchestration_id
                    )
            })
            .map(|record| record.id))
    }

    async fn post_coordinator_prompt(
        &self,
        pane_id: &str,
        prompt: &str,
        expected_agent_id: &str,
        timeout: Duration,
    ) -> Result<String, String> {
        match tokio::time::timeout(
            timeout,
            self.post_message(
                pane_id,
                Some(expected_agent_id),
                "your role as orchestrator",
                prompt,
                None,
                dot_agent_deck::daemon_protocol::PostOrigin::OrchestratorRemit,
            ),
        )
        .await
        {
            Ok(Ok(GatedQuery::Answered(id))) => Ok(id),
            Ok(Ok(GatedQuery::Unsupported)) => {
                Err("the deck has no agent inbox; upgrade it to deliver the context".into())
            }
            Ok(Err(error)) => Err(safe_message(error.to_string())),
            Err(_) => Err("orchestrator context post timed out".into()),
        }
    }
}

/// PRD #1666 part 2 (G-fix4): the handle an orchestration launch runs on —
/// `client` bound to the daemon process answering now, before anything is
/// prepared or started.
///
/// Every role id the launch learns then comes from that process, and every
/// request it makes with one — the coordinator's post, a rollback's stop —
/// reaches that process or nothing. Without it, a daemon restarted mid-launch
/// (the same build included, which every compatibility check admits) would
/// number unrelated agents with the role ids the rollback still holds, and the
/// rollback would stop them.
async fn bind_launch(client: &DaemonClient) -> Result<DaemonClient, String> {
    crate::daemon_bridge::bounded_reply("Hello", client.bound_to_current()).await
}

#[derive(Debug)]
struct OrchestrationLaunchResult {
    start_agent_id: String,
    agent_ids: Vec<String>,
    /// The daemon process the launch ran on (PRD #1666 part 2, G-fix7): its
    /// handle's binding ([`bind_launch`]), which minted every id above.
    /// [`Incarnation::UNNAMED`] from an ungated handle.
    incarnation: Incarnation,
}

/// PRD #1223 audit F4: how long one role's start may take — the whole
/// operation, which for a configured role is `start_prepared_role`'s fresh
/// handshake AND its start reply — before the launch stops waiting for it and
/// treats the role as failed.
///
/// [`crate::daemon_bridge::DECK_REPLY_TIMEOUT`], for that constant's reason: a
/// responsive deck answers a start in milliseconds (the spawn is synchronous,
/// and the prepared-start check runs in the deck's bounded blocking pool), so
/// this is headroom, not a tuned value. Without it a deck that took the
/// connection and never answered left the roles already started running for as
/// long as the peer held the socket, with the rollback that would stop them
/// queued behind the wait.
const ORCHESTRATION_ROLE_START_TIMEOUT: Duration = crate::daemon_bridge::DECK_REPLY_TIMEOUT;

/// PRD #1223 audit F4: how long ONE rollback stop may take. Each stop is
/// bounded on its own, so a stop the deck never answers costs this and the
/// rollback moves on to the next role instead of waiting behind it.
const ORCHESTRATION_ROLE_STOP_TIMEOUT: Duration = crate::daemon_bridge::DECK_REPLY_TIMEOUT;

/// PRD #2662 M5b: how long a close waits for the work of one agent in
/// Substrate: longer than the deck's own 30 seconds, so its answer arrives.
const SAVE_WORK_TIMEOUT: Duration = Duration::from_secs(40);

/// How one agent is stopped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct StopHow {
    /// Issue #1958: keep its dispatched worktree.
    keep_worktree: bool,
    /// PRD #2662 M5b: lose the work that did not come back, which the person
    /// was told.
    discard_work: bool,
    /// PRD #2662 M5b: a person's close, which the deck may make wait for its
    /// agent's work first: every one that does not discard it (Qodo, PR
    /// #2732), whatever the client has heard of where the agent runs.
    saves_work: bool,
    /// PRD #2662 M5b: the close comes after the person was asked about lost
    /// work, so an agent that ended meanwhile counts as stopped.
    asked: bool,
}

impl StopHow {
    /// For `restart_binding_tests`, which is Unix only.
    #[cfg(all(test, unix))]
    const KEEP: Self = Self {
        keep_worktree: true,
        discard_work: false,
        saves_work: false,
        asked: false,
    };

    /// A person's close of `agent_id`: its work is lost only when `work` is
    /// [`crate::dto::ClosingWork::Discard`] and `discard` names it.
    fn new(
        keep_worktree: bool,
        work: crate::dto::ClosingWork,
        discard: &[String],
        agent_id: &str,
    ) -> Self {
        let asked = work == crate::dto::ClosingWork::Discard;
        let discard_work = asked && discard.iter().any(|id| id == agent_id);
        Self {
            keep_worktree,
            discard_work,
            saves_work: !discard_work,
            asked,
        }
    }

    /// How long one such stop may take.
    fn limit(self) -> Duration {
        if self.saves_work {
            SAVE_WORK_TIMEOUT
        } else {
            ORCHESTRATION_ROLE_STOP_TIMEOUT
        }
    }

    async fn stop(self, client: &DaemonClient, agent_id: &str) -> Result<(), ClientError> {
        let stopped = if self.discard_work {
            client
                .stop_agent_discarding_work(agent_id, self.keep_worktree)
                .await
        } else if self.keep_worktree {
            client.stop_agent_keeping_worktree(agent_id).await
        } else {
            client.stop_agent(agent_id).await
        };
        match stopped {
            // It ended while the person was asked, such as a role of an
            // orchestration whose other role held the close up.
            Err(error)
                if self.asked
                    && dot_agent_deck::daemon_client::is_agent_not_found(&error, agent_id) =>
            {
                Ok(())
            }
            stopped => stopped,
        }
    }
}

/// PRD #2662 M5b: bring back the work of `roles` on deck `deck_id` before a
/// close stops them, and refuse the close, saying what it would lose, when
/// some did not come back. The TUI's close does the same (`ui_unsaved.rs`).
/// An agent with no such work, or a deck that keeps none, holds nothing up.
async fn save_work_first(
    state: &DesktopState,
    deck_id: &str,
    roles: &[crate::dto::StopOrchestrationRole],
) -> Result<(), DesktopActionError> {
    for role in roles {
        validate_agent_id(&role.agent_id)?;
    }
    let scope = crate::dto::DeckScope::resolve(Some(deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    let asks = roles.iter().map(|role| {
        // Bound to the process that listed the agent, as its stop is.
        let client = daemon.client.bound_to(role.incarnation.clone());
        async move {
            let ask = client.fetch_agent_work(&role.agent_id, true);
            match tokio::time::timeout(SAVE_WORK_TIMEOUT, ask).await {
                Ok(Ok(GatedQuery::Answered(work))) => work.lost,
                // Not an answer about the work: the stop asks the deck again.
                Ok(Ok(GatedQuery::Unsupported)) | Ok(Err(ClientError::Server(_))) => None,
                Ok(Err(other)) => Some(format!("the deck could not say what is saved: {other}")),
                Err(_) => Some(
                    "the deck did not say in time whether the agent's work is saved".to_string(),
                ),
            }
        }
    });
    let lost: Vec<(String, String)> = join_ordered(asks.collect())
        .await
        .into_iter()
        .zip(roles)
        .filter_map(|(lost, role)| Some((role.agent_id.clone(), lost?)))
        .collect();
    if lost.is_empty() {
        Ok(())
    } else {
        Err(DesktopActionError::unsaved_work(lost, None))
    }
}

/// PRD #2662 M5b: a stop's error as the webview reads it: one the deck
/// refused since it would lose `agent_id`'s work is the question
/// [`save_work_first`] asks.
fn stop_error(agent_id: &str, error: String) -> DesktopActionError {
    match unsaved_work_in(&error) {
        Some(lost) => {
            DesktopActionError::unsaved_work(vec![(agent_id.to_string(), lost.to_string())], None)
        }
        None => error.into(),
    }
}

/// A role a launch started (or found started by reconciliation), which a
/// rollback must stop.
#[derive(Debug, Clone)]
struct StartedRole {
    agent_id: String,
    role: String,
}

/// A role a rollback could not confirm is stopped, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
struct UnconfirmedStop {
    role: String,
    reason: String,
}

/// What [`rollback_orchestration_agents`] did: how many roles it was asked to stop,
/// and EVERY one whose stop it could not confirm.
#[derive(Debug)]
struct RollbackOutcome {
    attempted: usize,
    unconfirmed: Vec<UnconfirmedStop>,
}

impl RollbackOutcome {
    /// The sentence a launch error ends with.
    fn describe(&self) -> String {
        if self.unconfirmed.is_empty() {
            return format!("stopped {} already-started role(s)", self.attempted);
        }
        format!(
            "cleanup could not confirm stop for {} of {} already-started role(s): {}",
            self.unconfirmed.len(),
            self.attempted,
            self.unconfirmed
                .iter()
                .map(|stop| format!("{} ({})", safe_message(&stop.role), stop.reason))
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

/// Stop every started role, newest first.
///
/// Each stop is bounded by [`ORCHESTRATION_ROLE_STOP_TIMEOUT`] on its own (PRD #1223
/// audit F4), and a stop that fails or times out is recorded and the rollback
/// CONTINUES — the roles behind a wedged stop are still stopped, and the
/// outcome names every role whose stop was not confirmed rather than the first.
async fn rollback_orchestration_agents<D: OrchestrationDaemon + Sync>(
    daemon: &D,
    started: &[StartedRole],
) -> RollbackOutcome {
    let mut unconfirmed = Vec::new();
    for started_role in started.iter().rev() {
        if let Some(stop) = bounded_role_stop(daemon, started_role, StopHow::default()).await {
            unconfirmed.push(stop);
        }
    }
    RollbackOutcome {
        attempted: started.len(),
        unconfirmed,
    }
}

/// One role's stop under [`ORCHESTRATION_ROLE_STOP_TIMEOUT`]: `None` when the deck
/// confirmed it, otherwise the role and why it is not confirmed — refused, or
/// not answered within the bound. Shared by the rollback, which stops roles
/// one after another, and by [`stop_roles_concurrently`].
async fn bounded_role_stop<D: OrchestrationDaemon + Sync>(
    daemon: &D,
    role: &StartedRole,
    how: StopHow,
) -> Option<UnconfirmedStop> {
    let reason = match tokio::time::timeout(
        how.limit(),
        daemon.stop_orchestration_agent(&role.agent_id, how),
    )
    .await
    {
        Ok(Ok(())) => return None,
        Ok(Err(error)) => format!("{}: {}", safe_message(&role.agent_id), safe_message(error)),
        Err(_) => format!(
            "{}: the daemon did not answer the stop within {}s",
            safe_message(&role.agent_id),
            how.limit().as_secs()
        ),
    };
    Some(UnconfirmedStop {
        role: role.role.clone(),
        reason,
    })
}

/// PRD #1223 U4 — stop every one of `roles` at once, each under its own
/// [`ORCHESTRATION_ROLE_STOP_TIMEOUT`] and through its own daemon handle, and
/// return one outcome per role, aligned with `roles`: `None` for a confirmed
/// stop, otherwise why it is not.
///
/// Concurrent, as the TUI's Ctrl+W closes a tab's panes
/// (`close_panes_concurrently`): the stops are independent, so a wedged one
/// costs one bound for the whole close rather than one per role behind it.
/// A handle per role because each is bound to the daemon process that listed
/// that role (PRD #1666 part 2, G-fix4).
///
/// [`StopHow::keep_worktree`] (issue #1958) goes on EVERY role's stop: the deck
/// keeps the dispatched worktree at the first stop carrying the keep that it handles,
/// and which one that is depends on how the concurrent stops land.
#[cfg(test)]
async fn stop_roles_concurrently<D: OrchestrationDaemon + Sync>(
    roles: &[(&D, &StartedRole)],
    how: StopHow,
) -> Vec<Option<UnconfirmedStop>> {
    stop_roles_each(roles, &|_| how).await
}

/// [`stop_roles_concurrently`], each role stopped as `how` says for it.
async fn stop_roles_each<D: OrchestrationDaemon + Sync>(
    roles: &[(&D, &StartedRole)],
    how: &(dyn Fn(&StartedRole) -> StopHow + Sync),
) -> Vec<Option<UnconfirmedStop>> {
    join_ordered(
        roles
            .iter()
            .map(|(daemon, role)| bounded_role_stop(*daemon, role, how(role)))
            .collect(),
    )
    .await
}

/// Drive every future in `futures` concurrently on this task and return their
/// outputs in the order given. The crate's one join-all, kept here rather than
/// taking a `futures` dependency for it; each future is polled only until it
/// completes.
async fn join_ordered<F: std::future::Future>(futures: Vec<F>) -> Vec<F::Output> {
    let mut futures: Vec<std::pin::Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    let mut outputs: Vec<Option<F::Output>> = futures.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut pending = false;
        for (future, output) in futures.iter_mut().zip(outputs.iter_mut()) {
            if output.is_some() {
                continue;
            }
            match future.as_mut().poll(cx) {
                std::task::Poll::Ready(value) => *output = Some(value),
                std::task::Poll::Pending => pending = true,
            }
        }
        if pending {
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(())
        }
    })
    .await;
    outputs
        .into_iter()
        .map(|output| output.expect("every future completed"))
        .collect()
}

/// One role's start under [`ORCHESTRATION_ROLE_START_TIMEOUT`], with the elapsed
/// case reported as an ordinary — and INDETERMINATE — start failure, which is
/// what sends it through the caller's reconciliation, so a start that landed
/// although its reply never arrived is found and stopped with the rest.
async fn bounded_role_start<T>(
    start: impl std::future::Future<Output = Result<T, RoleStartFailure>>,
) -> Result<T, RoleStartFailure> {
    match tokio::time::timeout(ORCHESTRATION_ROLE_START_TIMEOUT, start).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(failure)) => Err(failure),
        Err(_) => Err(RoleStartFailure {
            message: format!(
                "the daemon did not answer the start within {}s",
                ORCHESTRATION_ROLE_START_TIMEOUT.as_secs()
            ),
            indeterminate: true,
        }),
    }
}

/// Why one role's start failed, and whether the deck may still act on it (PRD
/// #1223 audit V5).
///
/// `indeterminate` is what the reconciliation that follows reads: a start whose
/// outcome is unknown may still be spawned by the deck after the reconciliation
/// looked, so one the deck does not list is a start this launch cannot vouch
/// for rather than one that did not happen.
#[derive(Debug)]
struct RoleStartFailure {
    message: String,
    /// `true` when the request may have reached the deck and its outcome is
    /// unknown. `false` only when the outcome is known: the deck ANSWERED with
    /// a refusal, or the client never sent the request.
    indeterminate: bool,
}

impl RoleStartFailure {
    /// How a client error classifies.
    ///
    /// **Definitive** — the deck's own answer, or a request that was never
    /// written:
    ///
    /// * [`ClientError::Server`] is a refusal the deck composed, so it read the
    ///   request and started nothing;
    /// * [`ClientError::StartMayHaveSpawned`] is the deck's answer to a start
    ///   that failed after it started the agent's process, or one from a deck
    ///   that cannot say which (PRD #1790 audit 8). The deck attempts to roll
    ///   back what it started before it answers, so the start is finished and
    ///   no answer to it is still pending; that rollback is best-effort and can
    ///   leave a process whose stop was not confirmed, so "definitive" here
    ///   means the request is over, not that every process stopped. Whether
    ///   the command ran matters to the TUI's saved workspace, which the
    ///   desktop does not keep;
    /// * [`ClientError::SocketMissing`] is decided before a connection exists.
    ///
    /// **Indeterminate** — everything else, because nothing here can tell a
    /// connection that failed BEFORE the request was written from one that
    /// failed after the deck had read it:
    ///
    /// * [`ClientError::Io`] covers both, and the second is exactly the lost
    ///   reply this classification exists for;
    /// * [`ClientError::Malformed`] is the one that carries the lost reply in
    ///   practice — a deck that reads the request and then drops the connection
    ///   ends the client's read at `daemon closed connection before sending
    ///   RESP`, which is this variant and not `Io`. It also covers a reply this
    ///   client could not decode, which says nothing about what the deck did.
    ///
    /// Erring toward indeterminate costs a cleanup warning the user may not
    /// have needed; erring the other way loses a role that is running.
    fn from_client(error: ClientError) -> Self {
        let indeterminate = !matches!(
            error,
            ClientError::Server(_)
                | ClientError::StartMayHaveSpawned(_)
                | ClientError::SocketMissing(_)
        );
        Self {
            message: safe_message(error.to_string()),
            indeterminate,
        }
    }
}

/// Why [`launch_configured_orchestration`] failed: the
/// whole sentence, and — as data, not prose (PRD #1223 audits F6 and V2) —
/// every role it could not confirm is stopped, which
/// [`crate::dto::DesktopActionError::launch`] carries to the webview.
#[derive(Debug)]
struct LaunchFailure {
    message: String,
    unconfirmed_stops: Vec<String>,
    /// PRD #2662 M5b: what each role refused for unsaved work would lose, by
    /// agent id, whatever else failed beside it (Qodo, PR #2732).
    unsaved_work: Vec<(String, String)>,
    /// PRD #2662 M5b: with `unsaved_work`, what else failed, if anything.
    also_failed: Option<String>,
}

impl LaunchFailure {
    /// A failure after `rollback`, plus the role a reconciliation could not
    /// vouch for, if any.
    fn after_rollback(
        message: String,
        rollback: &RollbackOutcome,
        uncertain: Option<&UnconfirmedStop>,
    ) -> Self {
        Self {
            message,
            unconfirmed_stops: rollback
                .unconfirmed
                .iter()
                .chain(uncertain)
                .map(|stop| stop.role.clone())
                .collect(),
            unsaved_work: Vec::new(),
            also_failed: None,
        }
    }
}

impl From<String> for LaunchFailure {
    /// A failure before anything started, so there is nothing to confirm.
    fn from(message: String) -> Self {
        Self {
            message,
            unconfirmed_stops: Vec::new(),
            unsaved_work: Vec::new(),
            also_failed: None,
        }
    }
}

/// PRD #1666 S5: hand the coordinator prompt to the start role's inbox. Nothing
/// waits for the agent to start a session and nothing is typed: the message
/// waits in the inbox until the agent's component takes it or the agent answers
/// the doorbell. One post, not retried — a post the deck refused would only be
/// refused again, and one that timed out may have landed.
async fn deliver_coordinator_prompt<D: OrchestrationDaemon + Sync>(
    daemon: &D,
    pane_id: &str,
    agent_id: &str,
    prompt: &str,
) -> Result<(), String> {
    daemon
        .post_coordinator_prompt(pane_id, prompt, agent_id, COORDINATOR_DELIVERY_RPC_TIMEOUT)
        .await
        .map(|_| ())
        .map_err(|error| {
            format!(
                "orchestrator context was not posted: {}",
                safe_message(error)
            )
        })
}

/// After a role's start failed: look the role up by the pane and orchestration
/// identity the start carried, so a spawn that landed although its reply was
/// lost — or never arrived, because the start timed out — is added to
/// `started` and stopped by the rollback like the others.
///
/// `Some` is a role this launch cannot vouch for: the lookup itself failed, or
/// — after an INDETERMINATE failure (PRD #1223 audit V5), one whose request may
/// have reached the deck — it found nothing although the deck may still spawn
/// the role once whatever held its reply clears. Either way the rollback will
/// not stop it, so the caller reports it as cleanup it could not confirm.
async fn reconcile_failed_start<D: OrchestrationDaemon + Sync>(
    daemon: &D,
    started: &mut Vec<StartedRole>,
    pane_id: &str,
    orchestration_id: &str,
    role: &str,
    indeterminate: bool,
) -> Option<UnconfirmedStop> {
    match daemon
        .reconcile_orchestration_agent(pane_id, orchestration_id, ROLE_RECONCILE_RPC_TIMEOUT)
        .await
    {
        Ok(Some(agent_id)) => {
            if !started.iter().any(|known| known.agent_id == agent_id) {
                started.push(StartedRole {
                    agent_id,
                    role: role.to_string(),
                });
            }
            None
        }
        Ok(None) if !indeterminate => None,
        Ok(None) => Some(UnconfirmedStop {
            role: role.to_string(),
            reason: "the role's start was not answered, so the daemon may have received it, and \
                     the daemon did not list the role afterwards; if it starts late it will not \
                     be stopped"
                .to_string(),
        }),
        Err(reconciliation_error) => Some(UnconfirmedStop {
            role: role.to_string(),
            reason: format!(
                "could not reconcile the failed role by pane and orchestration identity: {}",
                safe_message(reconciliation_error)
            ),
        }),
    }
}

/// What an orchestration launch aimed at a deck that cannot start a role with
/// its configured command answers (PRD #1223 M6), and the reason the New agent
/// form shows in place of the orchestration chips on such a deck.
const CONFIGURED_ROLE_COMMAND_UNSUPPORTED: &str = "This daemon cannot start orchestration roles with their configured commands, so its orchestrations are not offered here. Nothing was started. Activate them from the TUI on that daemon's host, or upgrade the daemon.";

/// Issue #929: what an orchestration launch aimed at a deck that does not
/// advertise [`dot_agent_deck::daemon_protocol::CAP_ON_DEMAND_ORCHESTRATION`]
/// answers, and the reason the New agent form shows in place of the
/// orchestration chips on such a deck.
///
/// The app refuses EVERY orchestration there, not only an `on_demand = true`
/// one, because it cannot read the project config itself (linkage-check rule
/// 12) and an older deck ignores the `on_demand` key: it would prepare the
/// orchestration as an ordinary one and the app would start every role. The
/// decision and its cost are recorded on the PRD, issue #929.
const ON_DEMAND_ORCHESTRATION_UNSUPPORTED: &str = "This daemon predates on-demand orchestrations, so this app opens no orchestration on it. Nothing was started. Replace the daemon with the current release to open orchestrations here.";

/// One role of a configured orchestration launch (PRD #1223 M6), as
/// `StartPreparedAgent` with `use_configured_command` receives it: no
/// `command`, no `agent_type` and no `seed`, because the deck takes all three
/// from the role's config — sending any of them is refused.
///
/// What the request does carry is the TUI's role-spawn identity
/// (`src/tab.rs`): the role name as the pane name and membership role, its start
/// marker, its index, the orchestration and its directory, ONE orchestration id
/// shared by every role, and the run's title — which, like the TUI's, is absent
/// when the Name is empty so the tab falls back to the orchestration's name.
#[allow(clippy::too_many_arguments)]
fn configured_role_start_options(
    orchestration: &str,
    cwd: &str,
    role: &ProjectRole,
    role_index: usize,
    orchestration_id: &str,
    display_title: Option<&str>,
    pane_id: String,
    rows: u16,
    cols: u16,
) -> StartAgentOptions {
    StartAgentOptions {
        command: None,
        cwd: Some(cwd.to_string()),
        display_name: Some(role.name.clone()),
        rows,
        cols,
        env: vec![(DOT_AGENT_DECK_PANE_ID.into(), pane_id)],
        tab_membership: Some(TabMembership::Orchestration {
            name: orchestration.to_string(),
            role_index,
            role_name: role.name.clone(),
            is_start_role: role.start,
            orchestration_cwd: Some(cwd.to_string()),
            display_title: display_title.map(str::to_string),
            orchestration_id: Some(orchestration_id.to_string()),
        }),
        agent_type: None,
        seed: None,
    }
}

/// PRD #1223 M6: launch a prepared orchestration the way the TUI's `Ctrl+n`
/// does — every role with the command its project config gives it, started on
/// the deck in the order the preparation listed them.
///
/// The New agent launch comes here, and runs the commands the project-commands
/// review approved, as the TUI does (issue #824).
///
/// # How the start role gets its coordinator prompt
///
/// The same two ways the TUI's does. A **Pi** start role was seeded by the deck
/// at spawn — PRD #201's native delivery, with the deck's own PTY safety net —
/// because the deck, not this client, knows the role is Pi; this reads the type
/// the deck recorded and delivers nothing itself, which would be a second copy.
/// Every **other** start role gets [`deliver_coordinator_prompt`], the
/// readiness-gated, identity-bound submission, and a delivery that fails rolls
/// the launch back.
///
/// # A role that cannot be started
///
/// The roles already started are stopped again, in reverse order, and the
/// error names them — the TUI closes the panes it already created on the same
/// failure. A deck that does not advertise `prepared-role-command` is answered
/// by the client library without sending anything, and is reported as that.
#[allow(clippy::too_many_arguments)]
async fn launch_configured_orchestration<D: OrchestrationDaemon + Sync>(
    daemon: &D,
    orchestration: &str,
    display_title: Option<&str>,
    prepared: &PreparedOrchestration,
    rows: u16,
    cols: u16,
    orchestration_id: &str,
) -> Result<OrchestrationLaunchResult, LaunchFailure> {
    if prepared.roles.iter().filter(|role| role.start).count() != 1 {
        return Err(
            "the daemon prepared an orchestration without exactly one start role; nothing was started"
                .to_string()
                .into(),
        );
    }
    let mut started: Vec<StartedRole> = Vec::with_capacity(prepared.roles.len());
    let mut start_target = None;

    for (role_index, role) in prepared.roles.iter().enumerate() {
        // Issue #929: an on-demand orchestration starts only its start role;
        // the daemon starts each worker when the orchestrator delegates to it.
        // The start role keeps its own index, so it is seated where the
        // configuration puts it.
        if prepared.on_demand && !role.start {
            continue;
        }
        let pane_id = mint_desktop_pane_id();
        let options = configured_role_start_options(
            orchestration,
            &prepared.path,
            role,
            role_index,
            orchestration_id,
            display_title,
            pane_id.clone(),
            rows,
            cols,
        );
        // Every role that had started before this one — named in the error
        // whatever the rollback then manages, because it is what the user has
        // to know was touched. Taken before any reconciliation adds the failed
        // role itself.
        let already = if started.is_empty() {
            "no role had started".to_string()
        } else {
            format!(
                "roles already started: {}",
                started
                    .iter()
                    .map(|known| safe_message(&known.role))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        // PRD #1223 audit F4: the whole configured start — the client
        // library's fresh handshake and the start reply — is one bounded
        // operation, so a deck that never answers role N cannot hold roles
        // 1..N-1 running behind it.
        let (error, uncertain) = match bounded_role_start(daemon.start_configured_role(
            options,
            &prepared.token,
            role.runs_in,
        ))
        .await
        {
            Ok(GatedQuery::Answered(agent_id)) => {
                if role.start {
                    start_target = Some((pane_id, agent_id.clone()));
                }
                started.push(StartedRole {
                    agent_id,
                    role: role.name.clone(),
                });
                continue;
            }
            // Withheld by the client library: nothing reached the deck for this
            // role, so there is nothing to reconcile.
            Ok(GatedQuery::Unsupported) => (CONFIGURED_ROLE_COMMAND_UNSUPPORTED.to_string(), None),
            // A spawn can succeed and lose its reply — or, when the start timed
            // out, still be pending on the deck; reconcile by pane and
            // orchestration identity so a role that landed is stopped too.
            Err(failure) => {
                let uncertain = reconcile_failed_start(
                    daemon,
                    &mut started,
                    &pane_id,
                    orchestration_id,
                    &role.name,
                    failure.indeterminate,
                )
                .await;
                (safe_message(failure.message), uncertain)
            }
        };
        let rollback = rollback_orchestration_agents(daemon, &started).await;
        let reconciliation_note = uncertain
            .as_ref()
            .map(|stop| format!("; cleanup uncertainty: {}", stop.reason))
            .unwrap_or_default();
        return Err(LaunchFailure::after_rollback(
            format!(
                "failed to start orchestration role {}: {error}; {already}; {}{reconciliation_note}",
                safe_message(&role.name),
                rollback.describe(),
            ),
            &rollback,
            uncertain.as_ref(),
        ));
    }

    let Some((start_pane_id, start_agent_id)) = start_target else {
        let rollback = rollback_orchestration_agents(daemon, &started).await;
        return Err(LaunchFailure::after_rollback(
            format!(
                "the orchestration started no orchestrator; {}",
                rollback.describe()
            ),
            &rollback,
            None,
        ));
    };
    let delivered_by_deck = match daemon.launched_agent_type(&start_agent_id).await {
        Ok(agent_type) => agent_type == Some(AgentType::Pi),
        Err(error) => {
            let rollback = rollback_orchestration_agents(daemon, &started).await;
            return Err(LaunchFailure::after_rollback(
                format!(
                    "could not tell how the orchestrator receives its context: {}; {}",
                    safe_message(error),
                    rollback.describe()
                ),
                &rollback,
                None,
            ));
        }
    };
    if !delivered_by_deck
        && let Err(error) =
            deliver_coordinator_prompt(daemon, &start_pane_id, &start_agent_id, &prepared.prompt)
                .await
    {
        let rollback = rollback_orchestration_agents(daemon, &started).await;
        return Err(LaunchFailure::after_rollback(
            format!(
                "orchestrator context delivery failed: {}; {}",
                safe_message(error),
                rollback.describe()
            ),
            &rollback,
            None,
        ));
    }

    Ok(OrchestrationLaunchResult {
        start_agent_id,
        agent_ids: started.into_iter().map(|role| role.agent_id).collect(),
        incarnation: daemon.launch_incarnation(),
    })
}

/// Generic over the runtime (PRD #1666 part 2, G-fix5) so a command built on
/// it can also be invoked through Tauri's mock runtime, which is how a test
/// drives a command's real body over IPC.
fn ensure_main_webview<R: tauri::Runtime>(webview: &Webview<R>) -> Result<(), String> {
    if webview.label() == "main" {
        Ok(())
    } else {
        Err("desktop bridge commands are scoped to the main webview".into())
    }
}

/// PRD #1497 — a save turned reading's Settings switch off: every webview of
/// this app ends its reading, a start in progress included.
fn emit_reading_consent_off(app: &AppHandle) {
    let _ = app.emit("desktop://reading-consent-off", ());
}

/// PRD #1497 — a save left reading's Settings switch on and in force: a start
/// that read the settings before the save reached the disk, and was refused,
/// is tried again.
fn emit_reading_consent_on(app: &AppHandle) {
    let _ = app.emit("desktop://reading-consent-on", ());
}

fn emit_snapshot(app: &AppHandle, snapshot: &DesktopSnapshot) {
    let _ = app.emit("desktop://snapshot", snapshot);
}

/// PRD #2374 (PR #2378 review) — the agents a deck's watcher just showed,
/// recorded for voice ([`DesktopState::record_shown_agents`]) under the
/// watcher's claim `token`, so a watcher whose claim was retired or replaced
/// records nothing.
fn record_watched_agents(
    app: &AppHandle,
    endpoint: &Endpoint,
    token: u64,
    snapshot: &DesktopSnapshot,
) {
    if let Some(state) = app.try_state::<DesktopState>() {
        state.record_shown_agents(
            &endpoint.identity(),
            token,
            snapshot.connection.status == ConnectionStatus::Connected,
            &snapshot.agents,
        );
    }
}

/// PRD #2374 (PR #2378 review) — a deck's shown `agents` into `shown`, under
/// its id: kept while the deck is connected, removed otherwise.
pub(crate) fn record_shown_agents(
    shown: &std::sync::Mutex<HashMap<String, Vec<voice::DesktopAgent>>>,
    deck: &str,
    connected: bool,
    agents: &[voice::DesktopAgent],
) {
    let mut shown = shown
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if connected {
        shown.insert(deck.to_string(), agents.to_vec());
    } else {
        shown.remove(deck);
    }
}

fn ensure_explicit_start_connected(
    start_if_missing: bool,
    snapshot: &DesktopSnapshot,
) -> Result<(), String> {
    if !start_if_missing || snapshot.connection.status == ConnectionStatus::Connected {
        return Ok(());
    }
    Err(snapshot
        .connection
        .error
        .clone()
        .unwrap_or_else(|| "the local daemon did not become connected".into()))
}

async fn refresh_and_emit(app: &AppHandle, links: &DaemonLinks) -> DesktopSnapshot {
    let snapshot = get_snapshot(links).await;
    emit_snapshot(app, &snapshot);
    snapshot
}

/// Queue depth between the subscription reader and the refresh loop.
///
/// PRD #741 M4(b) split the two because [`EventSubscription::next_event`] is
/// **not cancel-safe** — `read_frame` accumulates a five-byte header across
/// awaits into a local buffer, so a `select!` arm that drops the future mid-read
/// loses those bytes and desynchronises the stream. An `mpsc::Receiver::recv` is
/// cancel-safe and an `Interval::tick` is, so the reader owns the subscription
/// exclusively and the loop selects on the channel instead.
///
/// Bounded rather than unbounded: a refresh loop that stalls must apply
/// backpressure to the socket rather than grow without limit. 512 is generous
/// against what it replaces — before this split the loop read at most one event
/// per full `get_snapshot()`, i.e. ~6.667/s, so any depth at all is an
/// improvement in how fast the desktop drains the daemon's broadcast.
const EVENT_QUEUE_DEPTH: usize = 512;

/// Start a watcher for every observed deck that has none (PRD #742 M3).
///
/// # One watcher per deck, and what that makes structural
///
/// #741 hit a **stale fold**: one watcher followed the selection, its event
/// subscription was a connection to exactly one daemon, and nothing about a
/// selection change ended it — so the previous deck's broadcasts went on being
/// folded into the view answering the new deck's snapshots. That fix was a
/// signal the watcher had to be told about. With N decks the hazard generalises
/// and gets worse, because the subscriptions are now **concurrent** rather than
/// sequential and `BroadcastMsg` carries no deck id at all.
///
/// So the isolation is built rather than remembered: each deck's watcher owns
/// its own [`AgentView`], so a fold cannot reach another deck's view because it
/// is in another task's object; and each stamps its own endpoint on what it
/// emits, so a record cannot be labelled with another deck's name because the
/// name comes from the task's own endpoint rather than from `selected_endpoint()`.
///
/// Per-deck watchers also settle the two things the PRD asks for by
/// construction: **retry and backoff are per deck**, so one unreachable deck
/// cannot starve the others, and **coalescing stays per watcher** — the
/// alternative, one coalescer over N streams, shares its 150 ms window across
/// decks and reintroduces exactly the cross-deck stall this milestone exists to
/// remove.
///
/// # Idempotent, and called from every path that can change the set
///
/// The claim is [`DesktopState::start_watcher_once_for`], so calling this again
/// for a deck that already has a watcher does nothing. The bootstrap paths call
/// it because they are where the app first has a deck to watch; `apply_selection`
/// calls it because a settings save can add a deck to the fleet **without**
/// moving the resolved selection — which is the "the set gained a member" signal
/// M2 derived and deliberately left without a consumer.
fn ensure_snapshot_watchers(app: &AppHandle, state: &DesktopState) {
    for endpoint in crate::dto::observed_decks() {
        spawn_deck_watcher(app, state, endpoint);
    }
}

/// The watcher loop for **one** deck.
fn spawn_deck_watcher(app: &AppHandle, state: &DesktopState, endpoint: Endpoint) {
    let key = endpoint.identity();
    // PRD #742 M8: the claim's TOKEN, carried to `register_watcher` below so it
    // can tell this claim from one a later `start_watcher_once_for` made for the
    // same deck. `None` means somebody else already holds the claim.
    let Some(claim) = state.start_watcher_once_for(&key) else {
        return;
    };
    let app = app.clone();
    // PRD #741 M4(a): the watcher holds its own handle on the link store. It is
    // the loop this milestone exists for — it is the thing that was paying two
    // connections per refresh at up to 6.667 refreshes a second — and it is
    // also the only place that can observe a daemon being replaced, because its
    // event subscription is the one connection the desktop holds open across
    // refreshes. Hence the `invalidate` below.
    let links = Arc::clone(&state.daemon);
    // PRD #741 M9: the selection signal. Subscribed here rather than inside the
    // task so the first observed generation is the one in force when the
    // watcher started, not whatever it happens to be when the task is polled.
    let mut selection = state.selection.subscribe();
    // PRD #1223 M3: this deck's refetch nudge, subscribed here for the same
    // reason the selection is — a start that lands before the task is first
    // polled must still be an edge the loop observes.
    let mut refetch = state.refetch_signal(&key);
    // PRD #2374: whether the webview consumes cards, subscribed here for the
    // selection's reason — a request that lands before the task is first
    // polled is still an edge the loop observes.
    let mut cards = state.agent_cards_signal();
    let token = claim;
    let handle = tauri::async_runtime::spawn(async move {
        // PRD #741 M4(b): the incremental agent list. It belongs to this task
        // and to nothing else — it is only ever correct while this task's
        // subscription is the one feeding it, so a second holder could not be
        // told whether its contents were live. PRD #742 M3: that is now also
        // what keeps one deck's fold out of another's, since there is one of
        // these per deck and a fold cannot reach across two objects.
        let mut view = AgentView::default();
        loop {
            let daemon = match links.trusted(&endpoint).await {
                Ok(daemon) if daemon.require_compatible().is_ok() => daemon,
                _ => {
                    view.resubscribed();
                    emit_unconnected_snapshot(&app, &endpoint, &links, token).await;
                    tokio::time::sleep(WATCH_RETRY_DELAY).await;
                    continue;
                }
            };
            // PRD #742 M14: bounded, like the handshake before it and the
            // `ListAgents` after it. Only the RESP that CONFIRMS the
            // subscription is bounded — the event frames that follow are
            // long-lived by design and are read by `spawn_event_reader`.
            // PRD #2374 (review B1): opted into the agent-card doorbells, which
            // a daemon forwards only to a subscriber that asked — and only
            // once the webview asked for cards (`agent_cards_consume`), so a
            // daemon serving a webview that shows none runs no card watcher
            // for it. Marked seen here: a request that lands from now on is an
            // edge `watch_one_subscription` re-subscribes on.
            let with_cards = *cards.borrow_and_update();
            let subscribe = async {
                if with_cards {
                    daemon.client.subscribe_events_with_agent_cards().await
                } else {
                    daemon.client.subscribe_events().await
                }
            };
            let subscription =
                match crate::daemon_bridge::bounded_reply("SubscribeEvents", subscribe).await {
                    Ok(subscription) => subscription,
                    Err(_) => {
                        // Could not even subscribe against a link that just said it
                        // was compatible: drop it rather than retry through it.
                        view.resubscribed();
                        // PRD #742 M3: THIS deck's link, not every deck's. A
                        // subscription that failed says nothing about the other
                        // machines in the fleet, and dropping their links would make
                        // one deck's bad moment cost N handshakes.
                        links.invalidate(&endpoint).await;
                        emit_unconnected_snapshot(&app, &endpoint, &links, token).await;
                        tokio::time::sleep(WATCH_RETRY_DELAY).await;
                        continue;
                    }
                };
            // A NEW subscription means the fold has a hole in it of unknown
            // size, so everything held is discarded and the first refresh under
            // this stream re-fetches. Called before the first event can arrive.
            view.resubscribed();
            // PRD #741 M9: anything announced before this subscription existed
            // is already accounted for by the establishment above, so the arm
            // starts from here rather than firing once on a stale edge.
            selection.mark_unchanged();
            let (events, reader) = spawn_event_reader(subscription);
            // PRD #1886: while this deck's events are watched, the app can
            // show its "Let agents stop the deck?" question, so the deck is
            // told someone may answer it. Ended with the subscription below,
            // or when this watcher is aborted, since dropping the guard ends it.
            let permission_watch = crate::agent_permission::hold_watch(daemon.client.clone());
            let ended = watch_one_subscription(
                &app,
                &endpoint,
                &links,
                token,
                &mut view,
                events,
                &mut selection,
                &mut refetch,
                &mut cards,
                with_cards,
            )
            .await;
            // The subscription is left whatever ended it: its reader goes now,
            // and the daemon connection with it, rather than lingering until
            // the next event on a deck that may send none (PR #2378 review).
            drop(reader);
            drop(permission_watch);
            // PRD #2374: the webview asked for cards while this subscription
            // ran without their doorbells. The link is healthy, so it is kept
            // and the watcher re-subscribes at once, with them.
            if ended == SubscriptionEnd::CardsRequested {
                continue;
            }
            // PRD #741 M4(a): the event stream ended. That is this watcher's
            // long-lived connection to its daemon going away, and a daemon
            // cannot be replaced without the old process dying and taking this
            // socket with it — so this is the signal that the held handshake may
            // now describe a process that no longer exists. Drop the link before
            // reconnecting; the loop's next `trusted` handshakes against
            // whatever is actually there now.
            //
            // A selection change reaches the same place for a different reason:
            // the link is not stale, it simply describes a deck whose applied
            // selection state has moved. `apply_selection` has already
            // invalidated it, and the call below is a no-op in that case rather
            // than a second mechanism.
            links.invalidate(&endpoint).await;
            // PRD #741 M9: the retry delay is a backoff for a deck that is not
            // answering. A selection change is a user's click, and there is a
            // healthy deck waiting at the other end of it, so it re-subscribes
            // straight away — a second of dead air after choosing a deck is the
            // whole of what the user would see.
            if ended == SubscriptionEnd::SelectionChanged {
                continue;
            }
            tokio::time::sleep(WATCH_RETRY_DELAY).await;
        }
    });
    state.register_watcher(&key, claim, handle);
}

/// Emit the snapshot of a deck its watcher could not subscribe to, and when it
/// is disconnected, why (issue #1490).
///
/// A remote deck's reason is asked on its host over ssh, so it is asked here,
/// on this deck's own watcher and at most every
/// [`crate::daemon_bridge::REMOTE_REASON_TTL`], rather than on every snapshot:
/// the snapshot goes out first with the stored answer, and again once a fresh
/// one arrives.
///
/// Both emits are dropped when a start began or ended for this deck since the
/// snapshot was begun (PR #1623 review): the snapshot then describes the deck
/// from before the start, and emitted after the start's connected one it would
/// paint a connected deck as disconnected. The check and the emit run under
/// the lock a start bumps the generation under, so neither can land after it.
async fn emit_unconnected_snapshot(
    app: &AppHandle,
    endpoint: &Endpoint,
    links: &DaemonLinks,
    token: u64,
) {
    let generation = links.reason_generation(endpoint);
    let mut snapshot = snapshot_with(endpoint, links, None).await;
    if !links.if_current(endpoint, generation, || emit_snapshot(app, &snapshot)) {
        return;
    }
    record_watched_agents(app, endpoint, token, &snapshot);
    if snapshot.connection.status == ConnectionStatus::Disconnected
        && links.refresh_disconnected_reason(endpoint).await
    {
        let reason = links.disconnected_reason(endpoint).await;
        snapshot.connection.disconnected_reason =
            Some(crate::dto::DisconnectedReasonDto::new(endpoint, &reason));
        links.if_current(endpoint, generation, || emit_snapshot(app, &snapshot));
    }
}

/// A source of daemon events the reader drains: an [`EventSubscription`], or
/// a stand-in in the tests.
trait EventSource: Send + 'static {
    fn next_event(
        &mut self,
    ) -> impl std::future::Future<Output = std::io::Result<Option<BroadcastMsg>>> + Send;
}

impl EventSource for EventSubscription {
    fn next_event(
        &mut self,
    ) -> impl std::future::Future<Output = std::io::Result<Option<BroadcastMsg>>> + Send {
        EventSubscription::next_event(self)
    }
}

/// The reader task of one subscription, ended when this is dropped.
///
/// PRD #2374 (PR #2378 review): a watcher that leaves a subscription whose
/// stream has NOT ended — the webview asked for cards, or the selection moved
/// — used to drop only the channel's receiver. The reader noticed only when
/// its next `tx.send` failed, so on a quiet deck it stayed blocked in
/// `next_event` holding the old [`EventSubscription`], and the daemon went on
/// serving that connection beside its replacement. Aborting the task drops
/// the subscription at once, which half-closes its socket and ends the
/// daemon's side of it. Cancelling a partly read frame is safe here because
/// the subscription is being discarded with it.
struct EventReader(tauri::async_runtime::JoinHandle<()>);

impl Drop for EventReader {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Drain one subscription into a channel until it ends, or until the returned
/// [`EventReader`] is dropped.
///
/// A task of its own so nothing can cancel a partially-read frame — see
/// [`EVENT_QUEUE_DEPTH`].
fn spawn_event_reader(
    mut subscription: impl EventSource,
) -> (tokio::sync::mpsc::Receiver<BroadcastMsg>, EventReader) {
    let (tx, rx) = tokio::sync::mpsc::channel(EVENT_QUEUE_DEPTH);
    let handle = tauri::async_runtime::spawn(async move {
        while let Ok(Some(msg)) = subscription.next_event().await {
            if tx.send(msg).await.is_err() {
                break;
            }
        }
        // Dropping `tx` here is what tells the refresh loop the stream ended,
        // and it happens after every already-read event has been delivered.
    });
    (rx, EventReader(handle))
}

/// Why [`watch_one_subscription`] returned (PRD #741 M9).
///
/// The two are not the same event and must not share a retry policy: a stream
/// that ended is a deck that may be gone, and backing off is right; a selection
/// change is a click, and backing off is a second of dead air the user reads as
/// the app ignoring them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubscriptionEnd {
    /// The daemon's event stream ended — EOF, an error, or a replaced daemon.
    Ended,
    /// The user chose a different deck, so this subscription is against the
    /// wrong one.
    SelectionChanged,
    /// PRD #2374: the webview asked for agent cards and this subscription
    /// has no card doorbells. Nothing is wrong with the link.
    CardsRequested,
}

/// The refresh loop for one subscription: fold what arrives, re-emit at the
/// coalesce floor, and wake on the reconciliation timer even when nothing
/// arrives at all.
///
/// Returns when the subscription ends, or when the selected deck changes.
///
/// PRD #742 M3: `endpoint` is the deck this subscription is against, and it is
/// the only deck this call ever names — the fold it fills, the events it stamps
/// and the snapshot it emits are all that deck's.
///
/// PRD #2374: `cards` and `with_cards` are the webview's card request and
/// whether this subscription was made with the card doorbells; kept as two
/// plain arguments beside the other signals rather than a struct of one use.
#[allow(clippy::too_many_arguments)]
async fn watch_one_subscription(
    app: &AppHandle,
    endpoint: &Endpoint,
    links: &DaemonLinks,
    token: u64,
    view: &mut AgentView,
    mut events: tokio::sync::mpsc::Receiver<BroadcastMsg>,
    selection: &mut tokio::sync::watch::Receiver<u64>,
    refetch: &mut tokio::sync::watch::Receiver<u64>,
    cards: &mut tokio::sync::watch::Receiver<bool>,
    with_cards: bool,
) -> SubscriptionEnd {
    let mut reconcile = tokio::time::interval(RECONCILE_INTERVAL);
    reconcile.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // `interval` fires immediately on its first tick; the refresh below already
    // fetches because a fresh view demands it, so consume that one here rather
    // than paying for it twice.
    reconcile.tick().await;
    // Deliberately NOT `mark_unchanged()`, unlike the selection: a nudge that
    // landed between subscriptions should wake this loop into its first
    // refresh now rather than leave the deck unlisted until the next event or
    // reconcile tick. The fresh view makes that refresh a fetch either way.
    //
    // Cleared when the sender is gone — `retain_watchers` dropped this deck and
    // is aborting this task — so a closed channel cannot complete the arm on
    // every pass and spin the loop.
    let mut refetch_open = true;
    // PRD #2374: watched only while this subscription has no card doorbells;
    // cleared, like `refetch_open`, once the sender is gone so a closed
    // channel cannot spin the loop.
    let mut cards_open = !with_cards;

    let mut last_refresh: Option<tokio::time::Instant> = None;
    loop {
        tokio::select! {
            msg = events.recv() => match msg {
                Some(msg) => {
                    emit_daemon_event(app, endpoint, &msg);
                    view.apply(&msg);
                }
                // The reader task is gone, so the subscription ended.
                None => return SubscriptionEnd::Ended,
            },
            _ = reconcile.tick() => view.mark_reconcile_due(),
            // PRD #1223 M3: a deck-targeted start just spawned an agent here,
            // and the daemon's `StartAgent` handler broadcasts nothing — so the
            // fold cannot know about it and the next emit has to be a fresh
            // listing. See
            // `DesktopState::refetch`.
            changed = refetch.changed(), if refetch_open => match changed {
                Ok(()) => view.mark_reconcile_due(),
                Err(_) => refetch_open = false,
            },
            // PRD #2374: the webview asked for cards; this subscription has
            // no doorbells for them, so it is replaced by one that does.
            changed = cards.changed(), if cards_open => match changed {
                Ok(()) if *cards.borrow_and_update() => return SubscriptionEnd::CardsRequested,
                Ok(()) => {}
                Err(_) => cards_open = false,
            },
            // PRD #741 M9: returns BEFORE the refresh below, deliberately, and
            // the shape is kept — but PRD #742 M3 changed what it buys, so the
            // reason is restated rather than inherited.
            //
            // It used to be the thing that stopped a MISLABEL: one watcher
            // followed the selection, so the fold under this arm was built from
            // the deck the user had just left and `snapshot_with(&selected_endpoint(), …)`
            // would have answered the NEW deck's snapshot out of it — one
            // machine's agents under another machine's name. That is no longer
            // what prevents it. This task's `endpoint` is fixed for its whole
            // life, so the fold and the label come from the same deck by
            // construction and could not disagree however late this arm fired.
            //
            // What returning still buys is the re-establishment, and it is a
            // real one: `retarget_selection` has just called
            // `DaemonLinks::invalidate_all`, so the link behind this
            // subscription is one the app has deliberately forgotten. Returning
            // discards the fold with the subscription that filled it, and
            // `view.resubscribed()` runs before the next stream can deliver
            // anything. The distinct return type is what keeps this off
            // `WATCH_RETRY_DELAY`: a selection change is a click with a healthy
            // deck behind it, and a second of dead air is the whole of what the
            // user would see.
            //
            // `changed()` errors only when every sender is gone, which cannot
            // happen while `DesktopState` is alive; treated as "no more
            // selection changes" rather than as a reason to end the watch.
            changed = selection.changed() => {
                if changed.is_ok() {
                    return SubscriptionEnd::SelectionChanged;
                }
            }
        }
        // Everything already queued is applied to THIS refresh rather than
        // costing one of its own. Before M4(b) each event cost a full
        // `ListAgents` and a 150 ms wait, so a burst of N drained at 6.667/s;
        // now a burst of N is N folds and one emit.
        drain_pending(app, endpoint, view, &mut events);
        if let Some(previous) = last_refresh {
            let elapsed = previous.elapsed();
            if elapsed < SNAPSHOT_COALESCE_INTERVAL {
                tokio::time::sleep(SNAPSHOT_COALESCE_INTERVAL - elapsed).await;
                // The sleep is the coalescing window: whatever landed during it
                // belongs to the snapshot about to be emitted.
                drain_pending(app, endpoint, view, &mut events);
            }
        }
        // PRD #741, Greptile P1 on #1035: the `select!` arm above observes a
        // selection change only while this loop is PARKED in it. Everything
        // from there to the emit runs outside it — `drain_pending`, and above
        // all the coalescing sleep, which is up to `SNAPSHOT_COALESCE_INTERVAL`
        // of wall clock — so a change landing in that stretch goes unseen until
        // the next iteration, by which time the emit has already happened.
        //
        // PRD #742 M3 narrowed what that costs, and the old note overstated it
        // from here on. It said the late emit "would have paired the NEW deck's
        // `selected_endpoint()` with a `view` folded from the OLD one". That was
        // true of a watcher that followed the selection; this one does not, so
        // the emit below pairs THIS deck's endpoint with THIS deck's fold
        // whenever it happens to run. What the poll still buys is promptness —
        // the re-establishment the arm above exists for, taken at the end of
        // this pass rather than one coalescing window later.
        //
        // Kept rather than removed because it is also the stronger of the two
        // observations: an arm only covers the window it is racing, while one
        // poll immediately before the emit covers everything since the last
        // observation — the drain, the sleep, and the snapshot decision itself.
        if selection_moved_since_last_seen(selection) {
            return SubscriptionEnd::SelectionChanged;
        }
        let snapshot = snapshot_with(endpoint, links, Some(view)).await;
        emit_snapshot(app, &snapshot);
        record_watched_agents(app, endpoint, token, &snapshot);
        // PRD #2374: the cards ride the same coalesced refresh — re-read on a
        // new subscription, on a card's doorbell and on the reconciliation
        // tick. A deck whose daemon has no cards emits nothing, and nothing is
        // read until the webview asked for cards.
        if view.take_cards_due() && with_cards {
            emit_agent_cards(app, endpoint, links).await;
        }
        // PRD #2557: a fleet-view doorbell (a view stored, a request sent or
        // gone unanswered, a delivery that changed) re-reads the deck's fleet
        // views, as a card's doorbell re-reads its cards. The doorbells ride
        // the card subscription, so nothing is read before the webview asked
        // for cards; a daemon without fleet views emits nothing. A membership
        // change or the reconciliation tick re-reads them only while Fleet is
        // on screen (`fleet_view_open`).
        let fleet_open = app.state::<DesktopState>().fleet_open();
        if view.take_fleet_views_due(fleet_open) && with_cards {
            emit_fleet_views(app, endpoint, links).await;
        }
        last_refresh = Some(tokio::time::Instant::now());
    }
}

/// PRD #2374: the `desktop://agent-cards` payload — one deck's cards as its
/// daemon computed them. `entries` are passed through as the daemon sent
/// them: the desktop computes nothing about status, needs-you, actions or
/// order (CLAUDE.md rule 18).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DesktopAgentCards {
    deck_id: String,
    instance_id: String,
    revision: u64,
    entries: Vec<dot_agent_deck::agent_cards::AgentCardEntry>,
    catalog_errors: Vec<String>,
    /// Issue #2418: the daemon advertised the card tree, so each entry's
    /// `parent`, `rollup` and `checked_refs` are its own (the shared client
    /// drops them otherwise). `false` for an older daemon, whose cards the
    /// webview draws as roots with no roll-up.
    tree: bool,
    /// Issue #2399: the daemon advertised batch card actions, so the webview
    /// may offer them (`agent_card_invoke_batch`). `false` for an older
    /// daemon, which the shared client never sends a batch.
    batch: bool,
    /// Issue #2399 (PR #2491 scope extension): the daemon advertised the
    /// card-action editor's request, so the webview may edit its card
    /// actions (`agent_card_catalog_edit`). `false` for an older daemon,
    /// whose actions the editor shows read-only.
    catalog_edit: bool,
}

impl DesktopAgentCards {
    fn new(endpoint: &Endpoint, answer: dot_agent_deck::daemon_client::AgentCardsAnswer) -> Self {
        let list = answer.list;
        Self {
            deck_id: crate::dto::deck_wire_id(endpoint),
            instance_id: list.instance_id,
            revision: list.revision,
            entries: list.entries,
            catalog_errors: list.catalog_errors,
            tree: answer.tree,
            batch: answer.batch,
            catalog_edit: answer.catalog_edit,
        }
    }
}

/// PRD #2374: read `endpoint`'s cards and emit them; nothing for a deck whose
/// daemon does not advertise cards, or that did not answer.
async fn emit_agent_cards(app: &AppHandle, endpoint: &Endpoint, links: &DaemonLinks) {
    let Ok(daemon) = links.trusted(endpoint).await else {
        return;
    };
    if daemon.require_compatible().is_err() {
        return;
    }
    if let Ok(GatedQuery::Answered(answer)) =
        crate::daemon_bridge::bounded_reply("ListAgentCards", daemon.client.list_agent_cards_tree())
            .await
    {
        let _ = app.emit(
            "desktop://agent-cards",
            DesktopAgentCards::new(endpoint, answer),
        );
    }
}

/// PRD #2374: the webview consumes agent cards. It calls this once, when the
/// surface that renders them mounts (the dashboard's Table | Cards switch);
/// from then on every deck watcher subscribes with the card doorbells and
/// pushes `desktop://agent-cards`, and [`agent_cards_list`] reads. Before it,
/// the bridge asks no daemon for cards.
#[tauri::command]
async fn agent_cards_consume(
    webview: Webview,
    state: State<'_, DesktopState>,
) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    state.consume_agent_cards();
    Ok(())
}

/// PRD #2374: the cards of deck `deck_id`, or `None` when its daemon does not
/// advertise them, or the webview has not asked for cards — the webview then
/// shows that deck's table only.
#[tauri::command]
async fn agent_cards_list(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
) -> Result<Option<DesktopAgentCards>, String> {
    ensure_main_webview(&webview)?;
    agent_cards_list_on(&state, &deck_id).await
}

/// [`agent_cards_list`] minus the webview. `None`, asking no daemon, until
/// the webview asked for cards ([`agent_cards_consume`]).
async fn agent_cards_list_on(
    state: &DesktopState,
    deck_id: &str,
) -> Result<Option<DesktopAgentCards>, String> {
    if !state.agent_cards_consumed() {
        return Ok(None);
    }
    let scope = crate::dto::DeckScope::resolve(Some(deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    match crate::daemon_bridge::bounded_reply(
        "ListAgentCards",
        daemon.client.list_agent_cards_tree(),
    )
    .await?
    {
        GatedQuery::Answered(answer) => Ok(Some(DesktopAgentCards::new(scope.endpoint(), answer))),
        GatedQuery::Unsupported => Ok(None),
    }
}

/// PRD #2557: the dashboard opened (`open`) or closed Fleet. While it is
/// closed the deck watchers re-read fleet views only on a fleet-view
/// doorbell; asks no daemon anything itself.
#[tauri::command]
async fn fleet_view_open(
    webview: Webview,
    state: State<'_, DesktopState>,
    open: bool,
) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    state.set_fleet_open(open);
    Ok(())
}

/// PRD #2557: deck `deck_id`'s fleet views — every live dispatcher's latest
/// view and the agents that belong to no dispatcher — or `None` when its
/// daemon does not advertise `fleet-view`. Read-only: the daemon sends
/// nothing to any agent for it.
#[tauri::command]
async fn fleet_views_list(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
) -> Result<Option<crate::dto::FleetViewsDto>, String> {
    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    match crate::daemon_bridge::bounded_reply(
        "ListFleetViews",
        daemon.client.list_fleet_views_identified(),
    )
    .await?
    {
        GatedQuery::Answered((list, incarnation)) => Ok(Some(crate::dto::FleetViewsDto::new(
            scope.endpoint(),
            list,
            incarnation,
            advertises_typed_presses(&daemon.client).await,
        ))),
        GatedQuery::Unsupported => Ok(None),
    }
}

/// PRD #2557: read `endpoint`'s fleet views and emit them
/// (`desktop://fleet-views`); nothing for a deck whose daemon does not
/// advertise `fleet-view`, or that did not answer.
async fn emit_fleet_views(app: &AppHandle, endpoint: &Endpoint, links: &DaemonLinks) {
    let Ok(daemon) = links.trusted(endpoint).await else {
        return;
    };
    if daemon.require_compatible().is_err() {
        return;
    }
    if let Ok(GatedQuery::Answered((list, incarnation))) = crate::daemon_bridge::bounded_reply(
        "ListFleetViews",
        daemon.client.list_fleet_views_identified(),
    )
    .await
    {
        let typed_presses = advertises_typed_presses(&daemon.client).await;
        let _ = app.emit(
            "desktop://fleet-views",
            crate::dto::FleetViewsDto::new(endpoint, list, incarnation, typed_presses),
        );
    }
}

/// Issue #2620 (PR #2639 review): whether `client`'s daemon advertises
/// `typed-presses`, which decides whether a Fleet press is typed (or handed
/// to the agent's integration) or posted to its inbox
/// ([`typed_or_inbox`]). A set the client cannot read counts as not
/// advertised: the webview then refuses nothing an older daemon would take.
async fn advertises_typed_presses(client: &DaemonClient) -> bool {
    client.capabilities().await.is_ok_and(|capabilities| {
        capabilities.supports(dot_agent_deck::daemon_protocol::CAP_TYPED_PRESSES)
    })
}

/// PRD #2557: ask the dispatcher in `dispatcher_pane_id` on deck `deck_id`
/// for a fresh fleet view: `force` for the user's Refresh; without it the
/// daemon asks only when there is no view or the view is older than its
/// limit, and never while a request is unanswered. Refused when the daemon
/// does not advertise `fleet-view`.
///
/// Issue #2616: the request names the catalog version this app draws (the
/// deck validator's latest, which [`crate::dto`] re-validates every view
/// with); the client sends it only to a daemon advertising
/// `fleet-view-catalog-versions`.
#[tauri::command]
async fn fleet_view_request(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    dispatcher_pane_id: String,
    force: bool,
) -> Result<crate::dto::FleetViewRequestDto, String> {
    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    match crate::daemon_bridge::bounded_reply(
        "RequestFleetView",
        daemon.client.request_fleet_view(
            &dispatcher_pane_id,
            force,
            Some(dot_agent_deck::fleet_view::CATALOG_VERSION_LATEST),
        ),
    )
    .await?
    {
        GatedQuery::Answered(answer) => Ok(answer.into()),
        GatedQuery::Unsupported => Err(FLEET_VIEW_UNSUPPORTED.to_string()),
    }
}

/// PRD #2557: what a fleet-view verb answers when the deck's daemon predates
/// fleet views.
const FLEET_VIEW_UNSUPPORTED: &str =
    "this deck's daemon does not support fleet views; upgrade it to use Fleet";

/// PRD #2557: send exactly `text` to the dispatcher in `dispatcher_pane_id`
/// on deck `deck_id`, as the user's press of control `source_component_id`
/// in the view `view_id` (revision `revision`), with what the user chose or
/// typed at each of its placeholders' paths (`values`: a text, or a list of
/// a multiple picker's options). Answers the inbox message's id; a repeat of
/// `request_id` sends nothing again. A refusal is the daemon's reason.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn fleet_view_control(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    dispatcher_pane_id: String,
    revision: u64,
    view_id: String,
    source_component_id: String,
    text: String,
    values: std::collections::BTreeMap<String, dot_agent_deck::fleet_view_store::ControlValue>,
    request_id: String,
) -> Result<String, String> {
    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    // Issue #2620: typed into the dispatcher's input box (or handed to its
    // integration) when the daemon offers it; an older daemon takes the
    // inbox verb exactly as before.
    let typed = dot_agent_deck::typed_delivery::TypedPressRequest {
        request_id: request_id.clone(),
        press: dot_agent_deck::typed_delivery::PressSource::FleetControl {
            dispatcher_pane_id: dispatcher_pane_id.clone(),
            revision,
            view_id: view_id.clone(),
            source_component_id: source_component_id.clone(),
            text: text.clone(),
            values: values.clone(),
        },
    };
    let request = dot_agent_deck::fleet_view_store::FleetControlRequest {
        dispatcher_pane_id,
        revision,
        view_id: Some(view_id),
        source_component_id,
        text,
        values,
        request_id,
    };
    let client = &daemon.client;
    fleet_control_answer(typed_or_inbox(client.typed_press(&typed), || {
        client.fleet_control(&request)
    }))
    .await
}

/// Issue #2620: a Fleet press or message sent with the typed verb, as the
/// inbox verb's answer: accepted is the delivery's id (the inbox message's
/// on the inbox route), a refusal the daemon's sentence. A daemon that does
/// not advertise `typed-presses` (the client library answers `Unsupported`
/// and sends nothing) gets `inbox`, the verb the press replaces. A typed
/// press whose answer was lost is unanswered, as an inbox one is, and marked
/// typed ([`FLEET_TYPED_UNANSWERED`]): asking again with the same request id
/// answers the first press and types nothing twice.
async fn typed_or_inbox<I>(
    typed: impl std::future::Future<
        Output = Result<GatedQuery<dot_agent_deck::typed_delivery::TypedPressResult>, ClientError>,
    >,
    inbox: impl FnOnce() -> I,
) -> Result<GatedQuery<dot_agent_deck::fleet_view_store::FleetControlResult>, ClientError>
where
    I: std::future::Future<
            Output = Result<
                GatedQuery<dot_agent_deck::fleet_view_store::FleetControlResult>,
                ClientError,
            >,
        >,
{
    match typed.await {
        Ok(GatedQuery::Answered(result))
            if result.outcome == dot_agent_deck::typed_delivery::OUTCOME_ACCEPTED =>
        {
            Ok(GatedQuery::Answered(
                dot_agent_deck::fleet_view_store::FleetControlResult {
                    message_id: result.delivery_id.unwrap_or_default(),
                },
            ))
        }
        Ok(GatedQuery::Answered(result)) => {
            Err(ClientError::Server(result.message.unwrap_or_else(|| {
                "the deck refused the press; nothing was sent".to_string()
            })))
        }
        Ok(GatedQuery::Unsupported) => inbox().await,
        Err(ClientError::Unanswered(detail)) => Err(ClientError::Unanswered(format!(
            "{FLEET_TYPED_UNANSWERED} {detail}"
        ))),
        Err(error) => Err(error),
    }
}

/// Issue #2620: what an unanswered typed press's detail starts with, after
/// [`FLEET_CONTROL_UNANSWERED`]: the webview offers Check again (the same
/// request id, which never types it twice) and no "I checked, clear this".
/// The webview reads it (`FLEET_TYPED_UNANSWERED` in
/// `desktop/src/lib/bridge.ts`).
const FLEET_TYPED_UNANSWERED: &str = "(typed)";

/// Issue #2620: cancel the typed press `delivery_id` on deck `deck_id` while
/// it waits. Answers nothing on success; a refusal is the daemon's sentence
/// (the press was already typed, or ended). A daemon that does not advertise
/// `typed-presses` never typed anything, so it has nothing to cancel.
#[tauri::command]
async fn cancel_typed_press(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    delivery_id: String,
) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    let answer = crate::daemon_bridge::bounded_reply(
        "CancelTypedPress",
        daemon.client.cancel_typed_press(&delivery_id),
    )
    .await?;
    typed_cancel_answer(answer)
}

/// Issue #2620 (review D1): Check again on a Fleet press or message whose
/// answer was lost: ask deck `deck_id` what it answered request
/// `request_id`, bound to the daemon process the press went to
/// (`incarnation`, when the webview knew it). A lookup only: no verb that
/// sends anything is called, whatever the deck answers, so Check again can
/// never send a press twice. Answers [`TypedPressStatusDto`]; an error means
/// the deck could not be asked (unreachable, or it did not answer in time),
/// which says nothing about the press.
#[tauri::command]
async fn typed_press_status(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    request_id: String,
    incarnation: Option<String>,
) -> Result<crate::dto::TypedPressStatusDto, String> {
    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    let client = match incarnation {
        Some(incarnation) => daemon.client.bound_to(Incarnation::from(Some(incarnation))),
        None => (*daemon.client).clone(),
    };
    let reply = tokio::time::timeout(
        crate::daemon_bridge::DECK_REPLY_TIMEOUT,
        client.typed_press_status(&request_id),
    )
    .await
    .map_err(|_| {
        format!(
            "the deck did not answer within {}s",
            crate::daemon_bridge::DECK_REPLY_TIMEOUT.as_secs()
        )
    })?;
    typed_status_answer(reply)
}

/// Issue #2620 (review D1): [`typed_press_status`]'s answer from the
/// client library's.
fn typed_status_answer(
    reply: Result<GatedQuery<dot_agent_deck::typed_delivery::TypedPressResult>, ClientError>,
) -> Result<crate::dto::TypedPressStatusDto, String> {
    use crate::dto::TypedPressStatusDto as Dto;
    match reply {
        Ok(GatedQuery::Answered(result)) => Ok(Dto::from_result(&result)),
        Ok(GatedQuery::Unsupported) => Ok(Dto::outcome(crate::dto::TYPED_STATUS_UNSUPPORTED)),
        Err(ClientError::DaemonRestarted | ClientError::DaemonUnnamed) => {
            Ok(Dto::outcome(crate::dto::TYPED_STATUS_RESTARTED))
        }
        Err(error) => Err(crate::dto::safe_message(error.to_string())),
    }
}

/// Issue #2620: [`cancel_typed_press`]'s answer from the daemon's.
fn typed_cancel_answer(
    answer: GatedQuery<dot_agent_deck::typed_delivery::TypedPressResult>,
) -> Result<(), String> {
    match answer {
        GatedQuery::Answered(result)
            if result.outcome == dot_agent_deck::typed_delivery::OUTCOME_ACCEPTED =>
        {
            Ok(())
        }
        GatedQuery::Answered(result) => {
            Err(crate::dto::safe_message(result.message.unwrap_or_else(
                || "the deck did not cancel it".to_string(),
            )))
        }
        GatedQuery::Unsupported => {
            Err("this deck's daemon types no presses, so there is nothing to cancel".to_string())
        }
    }
}

/// Issue #2616: send what the user wrote in the "Message the dispatcher"
/// field under the view of the dispatcher in `dispatcher_pane_id` on deck
/// `deck_id` to that dispatcher, marked as the user's message from Fleet. Answers the
/// inbox message's id; a repeat of `request_id` sends nothing again. Errors
/// read as [`fleet_view_control`]'s, so an unanswered send starts with
/// [`FLEET_CONTROL_UNANSWERED`]; a daemon that does not advertise
/// `fleet-view-message` answers [`FLEET_VIEW_MESSAGE_UNSUPPORTED`].
///
/// Audit round 2's N1: `incarnation` is the daemon process whose listing
/// drew the field ([`crate::dto::FleetViewsDto::incarnation`]). The message is
/// sent bound to it, so a successor process that numbered another dispatcher
/// with the same pane and agent id is sent nothing; one the listing did not
/// name is refused the same way. It is never learned again at send time.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn send_fleet_view_message(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    dispatcher_pane_id: String,
    expected_agent_id: String,
    text: String,
    request_id: String,
    incarnation: Option<String>,
) -> Result<String, String> {
    ensure_main_webview(&webview)?;
    let request = dot_agent_deck::fleet_view_store::FleetMessageRequest {
        dispatcher_pane_id,
        expected_agent_id,
        text,
        request_id,
    };
    fleet_message_on(&state, &deck_id, &request, &Incarnation::from(incarnation)).await
}

/// [`send_fleet_view_message`] minus the webview: the message sent on a
/// client bound to `incarnation`.
async fn fleet_message_on(
    state: &DesktopState,
    deck_id: &str,
    request: &dot_agent_deck::fleet_view_store::FleetMessageRequest,
    incarnation: &Incarnation,
) -> Result<String, String> {
    let scope = crate::dto::DeckScope::resolve(Some(deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    let client = daemon.client.bound_to(incarnation.clone());
    // Issue #2620: typed into the dispatcher's input box (or handed to its
    // integration) when the daemon offers it, bound to the same process.
    let typed = dot_agent_deck::typed_delivery::TypedPressRequest {
        request_id: request.request_id.clone(),
        press: dot_agent_deck::typed_delivery::PressSource::FleetMessage {
            dispatcher_pane_id: request.dispatcher_pane_id.clone(),
            expected_agent_id: request.expected_agent_id.clone(),
            text: request.text.clone(),
        },
    };
    fleet_message_answer(typed_or_inbox(client.typed_press(&typed), || {
        client.send_fleet_view_message(request)
    }))
    .await
}

/// Issue #2616: what a message send answers when the deck's daemon predates
/// messages from Fleet.
const FLEET_VIEW_MESSAGE_UNSUPPORTED: &str =
    "this deck's daemon does not take messages from Fleet; upgrade it to message the dispatcher";

/// Issue #2616: a message send's answer: [`fleet_control_answer`]'s, with
/// its own word for a daemon that does not take messages.
async fn fleet_message_answer(
    reply: impl std::future::Future<
        Output = Result<
            GatedQuery<dot_agent_deck::fleet_view_store::FleetControlResult>,
            ClientError,
        >,
    >,
) -> Result<String, String> {
    fleet_control_answer(reply).await.map_err(|error| {
        if error == FLEET_VIEW_UNSUPPORTED {
            FLEET_VIEW_MESSAGE_UNSUPPORTED.to_string()
        } else {
            error
        }
    })
}

/// PRD #2557: a control press's answer, bounded at the deck reply timeout
/// the other daemon calls use, so a daemon that took the connection and
/// stalls settles the press rather than leaving it pending forever (round 10
/// of the 2026-11-28 review). Only a refusal the daemon answered is not
/// sent. Every other failure after the press was handed to the connection —
/// no answer in time, a connection that broke, a reply cut off or malformed
/// ([`ClientError::Unanswered`]) — may still have sent it, so its error
/// starts with [`FLEET_CONTROL_UNANSWERED`] and the webview shows it as
/// uncertain and keeps its request id for a retry (rounds 11 and 13).
async fn fleet_control_answer(
    reply: impl std::future::Future<
        Output = Result<
            GatedQuery<dot_agent_deck::fleet_view_store::FleetControlResult>,
            ClientError,
        >,
    >,
) -> Result<String, String> {
    let timeout = crate::daemon_bridge::DECK_REPLY_TIMEOUT;
    let Ok(answer) = tokio::time::timeout(timeout, reply).await else {
        return Err(format!(
            "{FLEET_CONTROL_UNANSWERED}: the deck took the press but did not answer FleetControl within {}s",
            timeout.as_secs()
        ));
    };
    match answer {
        Ok(GatedQuery::Answered(result)) => {
            Ok(crate::dto::fleet_reply_message_id(result.message_id))
        }
        Ok(GatedQuery::Unsupported) => Err(FLEET_VIEW_UNSUPPORTED.to_string()),
        Err(ClientError::Unanswered(detail)) => {
            // Issue #2620: a typed press keeps its mark at the front, where
            // the webview reads it.
            let (typed, detail) = match detail.strip_prefix(FLEET_TYPED_UNANSWERED) {
                Some(rest) => (format!("{FLEET_TYPED_UNANSWERED} "), rest.trim_start()),
                None => (String::new(), detail.as_str()),
            };
            Err(format!(
                "{FLEET_CONTROL_UNANSWERED}: {typed}{}",
                crate::dto::safe_message(format!(
                    "the deck took the press but its answer was not read ({detail})"
                ))
            ))
        }
        Err(error) => Err(crate::dto::safe_message(error.to_string())),
    }
}

/// PRD #2557: what a control press's error starts with when the deck did
/// not answer it in time, so the press may still be sent. The webview reads
/// it (`FLEET_CONTROL_UNANSWERED` in `desktop/src/lib/bridge.ts`, whose test
/// reads this line).
const FLEET_CONTROL_UNANSWERED: &str = "fleet_control_unanswered";

/// PRD #2662: deck `deck_id`'s Substrate settings, read from its own daemon.
/// `unsupported` (with the sentence to show) when that daemon does not
/// advertise `substrate-settings`.
#[tauri::command]
async fn substrate_settings(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
) -> Result<
    crate::substrate::SubstrateReply<dot_agent_deck::substrate::settings::SubstrateSettingsView>,
    String,
> {
    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    crate::substrate::settings(&daemon.client).await
}

/// PRD #2662: set Substrate setting `key` of deck `deck_id` to `value` (empty
/// clears it) in that deck's daemon, answering the settings afterwards. A
/// refusal is the daemon's reason, and nothing was written. The webview names
/// no file: the daemon writes only its own `substrate.toml`.
#[tauri::command]
async fn substrate_set(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    key: String,
    value: String,
) -> Result<
    crate::substrate::SubstrateReply<dot_agent_deck::substrate::settings::SubstrateSettingsView>,
    String,
> {
    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    crate::substrate::set(&daemon.client, &key, &value).await
}

/// PRD #2662 M5c fix round 6: save the **Set up Substrate…** guide's
/// kubeconfig (`None` keeps the saved one) and context of deck `deck_id` as
/// one choice; the deck refuses a context a kubeconfig it can read does not
/// offer. With no `context`, the saved context goes with the kubeconfig
/// only when that is the saved kubeconfig, judged by the deck's stored
/// values (fix round 7, A7-1). On
/// a daemon that cannot save the pair, the two are saved one at a time.
#[tauri::command]
async fn substrate_set_cluster(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    kubeconfig: Option<String>,
    context: Option<String>,
) -> Result<
    crate::substrate::SubstrateReply<dot_agent_deck::substrate::settings::SubstrateSettingsView>,
    String,
> {
    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    crate::substrate::set_cluster(&daemon.client, kubeconfig.as_deref(), context.as_deref()).await
}

/// PRD #2662 M5a: allow `host` through the network of agent `agent_id` of
/// deck `deck_id` (bound to the daemon process `incarnation` that listed
/// it), or of every agent on that deck when `agent_id` is absent. The host
/// leaves the agents' blocked lists.
#[tauri::command]
async fn substrate_allow(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    host: String,
    agent_id: Option<String>,
    incarnation: Option<Incarnation>,
) -> Result<crate::substrate::SubstrateReply<bool>, String> {
    ensure_main_webview(&webview)?;
    dot_agent_deck::substrate::egress::validate_pattern(&host).map_err(safe_message)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    match agent_id {
        Some(agent_id) => {
            validate_agent_id(&agent_id)?;
            // Bound to the daemon process that listed the agent, as a stop
            // is: a successor that numbered another agent with this id is
            // sent nothing.
            let client = daemon.client.bound_to(incarnation.unwrap_or_default());
            crate::substrate::allow(&client, &host, Some(&agent_id)).await
        }
        None => crate::substrate::allow(&daemon.client, &host, None).await,
    }
}

/// PRD #2662 M5b: bring the work of agent `agent_id` of deck `deck_id` back
/// now; the agent's row then says when it was saved. `incarnation` is the
/// daemon process that listed it.
#[tauri::command]
async fn substrate_fetch_work(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    agent_id: String,
    incarnation: Option<Incarnation>,
) -> Result<crate::substrate::SubstrateReply<bool>, String> {
    ensure_main_webview(&webview)?;
    validate_agent_id(&agent_id)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    let client = daemon.client.bound_to(incarnation.unwrap_or_default());
    crate::substrate::fetch_work(&client, &agent_id).await
}

/// PRD #2662 M5b: what an agent started in Substrate for directory `path` of
/// deck `deck_id` does not get of it, for the New agent form, in the TUI
/// form's words; `None` when that is nothing, or the deck cannot say.
#[tauri::command]
async fn substrate_project_note(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    path: String,
) -> Result<Option<String>, String> {
    ensure_main_webview(&webview)?;
    validate_pasted_project_path(&path)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    Ok(crate::substrate::project_note(&daemon.client, &path).await)
}

/// PRD #2662 M5c: the contexts of the kubeconfig at `kubeconfig` on deck
/// `deck_id`'s machine (absent: the deck's saved setting, else its own
/// lookup), for the **Set up Substrate…** guide's Cluster step. Reads only.
/// `unsupported` when that daemon does not advertise `substrate-setup`.
#[tauri::command]
async fn substrate_kube_contexts(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    kubeconfig: Option<String>,
) -> Result<
    crate::substrate::SubstrateReply<dot_agent_deck::substrate::discovery::KubeContexts>,
    String,
> {
    ensure_main_webview(&webview)?;
    // The field as the person typed it, judged by the rule a save applies
    // before the deck is asked to read it, and sent unaltered (fix round 6,
    // R6-1): the deck reads the kubeconfig that value would leave in effect.
    crate::substrate::typed_kubeconfig_refused(kubeconfig.as_deref())?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    crate::substrate::kube_contexts(&daemon.client, kubeconfig.as_deref()).await
}

/// PRD #2662 M5c: the control API and router addresses the cluster deck
/// `deck_id`'s saved kubeconfig and context reach exposes, as proposals for
/// the guide's Addresses step. Reads only, and saves nothing. `unsupported`
/// when that daemon does not advertise `substrate-setup`.
#[tauri::command]
async fn substrate_discover(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
) -> Result<
    crate::substrate::SubstrateReply<dot_agent_deck::substrate::discovery::SubstrateDiscovery>,
    String,
> {
    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    crate::substrate::discover(&daemon.client).await
}

/// PRD #2662: run the Substrate connection check on deck `deck_id`'s daemon.
#[tauri::command]
async fn substrate_test(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
) -> Result<crate::substrate::SubstrateReply<crate::substrate::SubstrateReportDto>, String> {
    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    crate::substrate::test(&daemon.client).await
}

/// PRD #1790 stage 2: deck `deck_id`'s interrupted work, from daemon
/// process `instance_id` (the deck's connection's incarnation), with each
/// item's Git and pull request facts when `git` is set. `unsupported` when
/// that daemon does not advertise `interrupted-work` or is another process.
#[tauri::command]
async fn interrupted_work_list(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    instance_id: String,
    git: bool,
) -> Result<
    crate::dto::InterruptedWorkReply<dot_agent_deck::interrupted_work::InterruptedList>,
    String,
> {
    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    crate::interrupted_work::list(&daemon.client, &instance_id, git).await
}

/// PRD #1790 stage 2: one interrupted item of deck `deck_id` and a page of
/// its kept reports' text, from its `reports_from`-th on, or with `report`
/// that one report — a report past the ones the list carries included.
#[tauri::command]
async fn interrupted_work_show(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    instance_id: String,
    id: String,
    report: Option<String>,
    reports_from: Option<usize>,
) -> Result<
    crate::dto::InterruptedWorkReply<dot_agent_deck::interrupted_work::InterruptedShow>,
    String,
> {
    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    crate::interrupted_work::show(
        &daemon.client,
        &instance_id,
        &id,
        report.as_deref(),
        reports_from,
    )
    .await
}

/// PRD #1790 stage 2: reclaim interrupted item `id` of deck `deck_id` —
/// remove its worktree, keep its branch — or with `dry_run` ask what that
/// would do. Sent with no pane claim: the desktop is the person's client.
#[tauri::command]
async fn interrupted_work_reclaim(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    instance_id: String,
    id: String,
    dry_run: bool,
) -> Result<
    crate::dto::InterruptedWorkReply<dot_agent_deck::interrupted_work::ReclaimOutcome>,
    String,
> {
    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    crate::interrupted_work::reclaim(&daemon.client, &instance_id, &id, dry_run).await
}

/// PRD #1790 stage 2: dismiss exactly the interrupted items `ids` name on
/// deck `deck_id` — Dismiss all sends the ids it listed, never "all". Sent
/// with no pane claim.
#[tauri::command]
async fn interrupted_work_dismiss(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    instance_id: String,
    ids: Vec<String>,
) -> Result<
    crate::dto::InterruptedWorkReply<dot_agent_deck::interrupted_work::DismissOutcome>,
    String,
> {
    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    crate::interrupted_work::dismiss(&daemon.client, &instance_id, ids).await
}

/// PRD #1790 stage 3: restore the attempts `agents` of interrupted item `id`
/// on deck `deck_id` with their conversations, or with `dry_run` ask what
/// that would do. The daemon starts the agent. Sent with no pane claim, and
/// not behind the experimental flag (issue #2494).
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn interrupted_work_restore(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    instance_id: String,
    id: String,
    agents: Vec<String>,
    mode: dot_agent_deck::interrupted_work::RestoreMode,
    dry_run: bool,
) -> Result<
    crate::dto::InterruptedWorkReply<dot_agent_deck::interrupted_work::RestoreOutcome>,
    String,
> {
    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    crate::interrupted_work::restore(&daemon.client, &instance_id, &id, agents, mode, dry_run).await
}

/// PRD #1790 stage 3: start attempt `agent` of interrupted item `id` on deck
/// `deck_id` over in its folder, without its conversation, or with `dry_run`
/// ask what that would do. Sent with no pane claim.
#[tauri::command]
async fn interrupted_work_start_over(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    instance_id: String,
    id: String,
    agent: String,
    dry_run: bool,
) -> Result<
    crate::dto::InterruptedWorkReply<dot_agent_deck::interrupted_work::StartOverOutcome>,
    String,
> {
    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    crate::interrupted_work::start_over(&daemon.client, &instance_id, &id, &agent, dry_run).await
}

/// PRD #1790 decision D4: send agent `agent_id` on deck `deck_id` the saved
/// task the deck held when its automatic restore started the agent over.
/// `instance_id` is the daemon process whose row offered it (review R6): a
/// process that replaced it is sent nothing. Answers `None` once it was
/// sent, or the sentence saying why it was not. Sent with no pane claim: a
/// person's request.
#[tauri::command]
async fn send_saved_task(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    instance_id: String,
    agent_id: String,
) -> Result<Option<String>, String> {
    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    crate::interrupted_work::send_saved_task(&daemon.client, &instance_id, &agent_id).await
}

/// PRD #2374: invoke action `action_id` of the card of agent `agent_id` in
/// `pane_id` on deck `deck_id`. `instance_id` is the daemon process that
/// listed the card and `action_token` the version of the action the user was
/// shown; the shared client binds the call to that process, so a successor
/// that numbered an unrelated agent the same is sent nothing, and the daemon
/// refuses an action that changed since (`stale_action`). The answer is the
/// daemon's result as is — a refusal is `outcome: "refused"` with its code —
/// or `daemon_replaced` / `unsupported`. `request_id` names the press, so a
/// repeat sends nothing again. The wait is bounded (issue #2490,
/// [`agent_card_invoke_on`]).
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn agent_card_invoke(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    pane_id: String,
    agent_id: String,
    action_id: String,
    action_token: String,
    confirm: bool,
    text: Option<String>,
    request_id: String,
    instance_id: String,
) -> Result<dot_agent_deck::agent_cards::CardActionResult, String> {
    ensure_main_webview(&webview)?;
    let target = dot_agent_deck::agent_cards::CardActionTarget {
        instance_id,
        pane_id,
        agent_id,
        action_id,
        action_token,
    };
    agent_card_invoke_on(
        &state,
        &deck_id,
        &target,
        &request_id,
        confirm,
        text.as_deref(),
    )
    .await
}

/// How long the desktop waits for a daemon's answer to one card press (issue
/// #2490): what a one-entry executed batch is allowed
/// ([`card_batch_reply_timeout`]), since the daemon does the same work for a
/// press as for one batch entry — a prompt is an in-memory post, a close waits
/// for its agent to stop.
pub(crate) fn card_action_reply_timeout() -> Duration {
    card_batch_reply_timeout(dot_agent_deck::agent_cards::CardBatchMode::Execute, 1)
}

/// PRD #2662 M5b: `bound`, and for a card's close the time the deck may take to
/// bring back the work of each agent it closes.
fn saving_card_timeout(action_id: &str, entries: usize, bound: Duration) -> Duration {
    if !matches!(action_id, "close" | "close-keep-worktree") {
        return bound;
    }
    let entries = u32::try_from(entries).unwrap_or(u32::MAX);
    bound
        .saturating_add(SAVE_WORK_TIMEOUT.saturating_mul(entries))
        .min(CARD_BATCH_EXECUTE_CEILING)
}

/// A single press's answer whose fate the bridge cannot confirm (issue
/// #2490): outcome [`CARD_BATCH_UNKNOWN`] with `code`, as an executed batch
/// entry's would be. Neither `refused` ("not sent") nor `sent`.
fn card_action_unknown(
    request_id: &str,
    code: &str,
    message: &str,
) -> dot_agent_deck::agent_cards::CardActionResult {
    dot_agent_deck::agent_cards::CardActionResult {
        request_id: request_id.to_string(),
        outcome: CARD_BATCH_UNKNOWN.to_string(),
        message_id: None,
        kept_worktree: None,
        code: Some(code.to_string()),
        message: Some(safe_message(message)),
        entry_revision: None,
    }
}

/// [`agent_card_invoke`] minus the webview (issue #2490).
///
/// The whole command — acquiring the trusted link, then the exchange — runs
/// against one deadline, [`card_action_reply_timeout`] from when it starts,
/// as a batch does ([`agent_card_invoke_batch_on`]):
///
/// - a failure known to come before the request was written (the deck could
///   not be reached or trusted in time, its `Hello` failed or was declined)
///   is an error, which the webview shows as not sent; a daemon that replaced
///   the one that listed the card is `refused` with `daemon_replaced`, nothing
///   sent.
/// - a failure after it was written (the connection broke, the reply was cut
///   off or unreadable) is outcome [`CARD_BATCH_UNKNOWN`] with
///   [`CODE_CARD_BATCH_CONNECTION_LOST`]: the daemon may have acted on it.
/// - the bound running out once the link is held is outcome
///   [`CARD_BATCH_UNKNOWN`] with [`CODE_CARD_BATCH_NO_ANSWER`]: the bound does
///   not say whether the request was written, and the deck may still deliver
///   it, so it claims neither.
///
/// Nothing is sent again: the user decides, from the card, whether to.
pub(crate) async fn agent_card_invoke_on(
    state: &DesktopState,
    deck_id: &str,
    target: &dot_agent_deck::agent_cards::CardActionTarget,
    request_id: &str,
    confirm: bool,
    text: Option<&str>,
) -> Result<dot_agent_deck::agent_cards::CardActionResult, String> {
    let deadline = saving_card_timeout(&target.action_id, 1, card_action_reply_timeout());
    let until = tokio::time::Instant::now() + deadline;
    let scope = crate::dto::DeckScope::resolve(Some(deck_id))?;
    let daemon = match tokio::time::timeout_at(until, state.daemon.trusted(scope.endpoint())).await
    {
        Ok(Ok(daemon)) => daemon,
        Ok(Err(error)) => return Err(safe_message(error)),
        Err(_) => {
            return Err(format!(
                "the deck could not be reached within {}s; nothing was sent",
                deadline.as_secs()
            ));
        }
    };
    daemon.require_compatible()?;
    let client = &daemon.client;
    // Issue #2620: an action that sends text is typed into the agent's input
    // box (or handed to its integration) when the daemon offers it; an older
    // daemon, and an action that sends no text (a close, an open), take the
    // card verb as before.
    let reply = async {
        let typed = dot_agent_deck::typed_delivery::TypedPressRequest {
            request_id: request_id.to_string(),
            press: dot_agent_deck::typed_delivery::PressSource::CardAction {
                pane_id: target.pane_id.clone(),
                agent_id: target.agent_id.clone(),
                action_id: target.action_id.clone(),
                action_token: target.action_token.clone(),
                instance_id: target.instance_id.clone(),
                confirm,
                text: text.map(str::to_string),
            },
        };
        match client.typed_press(&typed).await? {
            GatedQuery::Answered(result)
                if !dot_agent_deck::typed_delivery::sends_no_text(&result) =>
            {
                Ok(GatedQuery::Answered(
                    dot_agent_deck::typed_delivery::typed_card_result(&result),
                ))
            }
            _ => {
                client
                    .invoke_card_action(target, request_id, confirm, text)
                    .await
            }
        }
    };
    let answer = match tokio::time::timeout_at(until, reply).await {
        Ok(Ok(answer)) => answer,
        Ok(Err(ClientError::DaemonRestarted | ClientError::DaemonUnnamed)) => {
            return Ok(dot_agent_deck::agent_cards::CardActionResult::refused(
                request_id,
                dot_agent_deck::agent_cards::CODE_DAEMON_REPLACED,
                "the deck's daemon was restarted after this card was read; nothing was sent",
            ));
        }
        Ok(Err(ClientError::Unanswered(detail))) => {
            return Ok(card_action_unknown(
                request_id,
                CODE_CARD_BATCH_CONNECTION_LOST,
                &card_batch_connection_lost_message(&detail),
            ));
        }
        Ok(Err(error)) => return Err(safe_message(error.to_string())),
        Err(_) => {
            return Ok(card_action_unknown(
                request_id,
                CODE_CARD_BATCH_NO_ANSWER,
                &card_batch_no_answer_message(deadline),
            ));
        }
    };
    Ok(match answer {
        GatedQuery::Answered(result) => result,
        GatedQuery::Unsupported => dot_agent_deck::agent_cards::CardActionResult::refused(
            request_id,
            "unsupported",
            "this deck's daemon does not support agent cards; upgrade it to act on cards",
        ),
    })
}

/// Issue #2399: preview or execute action `action_id` on many cards of deck
/// `deck_id` in one request (`mode` `preview` or `execute`). `instance_id` is
/// the daemon process that listed the cards; the shared client binds the call
/// to it and withholds it from a daemon that does not advertise batches. An
/// execution's `entries` carry the token and instance their preview
/// answered, and the daemon checks each as a single press. The answer is the
/// daemon's, one outcome per entry; a replaced or older daemon answers every
/// entry `failed` with `daemon_replaced` / `unsupported`, nothing sent. The
/// wait is bounded ([`card_batch_reply_timeout`]).
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn agent_card_invoke_batch(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    instance_id: String,
    action_id: String,
    mode: dot_agent_deck::agent_cards::CardBatchMode,
    request_id: String,
    entries: Vec<dot_agent_deck::agent_cards::CardBatchEntry>,
) -> Result<dot_agent_deck::agent_cards::CardBatchResult, String> {
    ensure_main_webview(&webview)?;
    agent_card_invoke_batch_on(
        &state,
        &deck_id,
        &instance_id,
        &action_id,
        mode,
        &request_id,
        entries,
    )
    .await
}

/// Issue #2399 (PR #2491 scope extension): the card-action editor. With no
/// `edit`, read deck `deck_id`'s editable card actions; with one, ask its
/// daemon to apply it to the daemon's own user config and answer the actions
/// afterwards. The webview names no file: the daemon writes only its own user
/// config. `instance_id` is the daemon process whose card actions the user was
/// shown; a daemon that replaced it is sent nothing, and a request naming none
/// is refused unsent (an `Option` so that refusal is said in words rather than
/// as a missing argument). A refused edit is the
/// daemon's reason; a daemon without the editor's capability is sent nothing.
/// The wait is bounded
/// ([`crate::daemon_bridge::DECK_REPLY_TIMEOUT`]).
#[tauri::command]
async fn agent_card_catalog_edit(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    instance_id: Option<String>,
    edit: Option<dot_agent_deck::card_catalog::CatalogActionEdit>,
) -> Result<dot_agent_deck::card_catalog::EditableCardCatalog, String> {
    ensure_main_webview(&webview)?;
    agent_card_catalog_edit_on(&state, &deck_id, instance_id.as_deref(), edit).await
}

/// What the editor says for a deck whose daemon cannot edit card actions.
pub(crate) const CARD_CATALOG_EDIT_UNSUPPORTED: &str = "this deck's daemon is from a release whose card actions cannot be edited from the app; upgrade it, or edit its user config file";

/// PR #2491 review (Qodo 4): why a read or an edit bound to the daemon process
/// whose card actions the user was shown reached no daemon: another process
/// answers at the deck now. An edit adds that nothing was saved.
pub(crate) const CARD_CATALOG_DAEMON_REPLACED: &str =
    "the deck's daemon was restarted since its cards were read";

/// PR #2491 audit (A1): why a read or an edit that names no daemon process
/// reached no daemon. Without the process whose card actions the user was
/// shown, a replacement could not be told from it, so nothing is sent. An
/// edit adds that nothing was saved.
pub(crate) const CARD_CATALOG_DAEMON_UNNAMED: &str =
    "the app did not say which of the deck's daemon processes its card actions were read from";

/// The words in an edit's failure that say it may have been saved: its answer
/// was lost after it was sent. The webview's bridge looks for them
/// (`CARD_CATALOG_EDIT_MAY_HAVE_SAVED` in `desktop/src/lib/bridge.ts`) to tell
/// such a failure from a refusal (issue #2399 review 8).
pub(crate) const CARD_CATALOG_EDIT_MAY_HAVE_SAVED: &str = "it may have been saved";

/// [`agent_card_catalog_edit`] minus the webview. Reaching and trusting the
/// deck and the exchange run against one deadline,
/// [`crate::daemon_bridge::DECK_REPLY_TIMEOUT`] from when it starts, so a deck
/// that never answers holds the editor no longer than any round trip. A
/// refusal is the daemon's reason as it gave it, and nothing was written. An
/// edit that failed, or ran out of time, once it was being written says it
/// may have been saved ([`CARD_CATALOG_EDIT_MAY_HAVE_SAVED`]); the editor then
/// reads the catalog once more instead of repeating the edit. One that failed
/// or ran out of time before that, connecting or on the `Hello`, says nothing
/// was saved. The request is bound to the daemon process `instance_id` names
/// (PR #2491 review, Qodo 4), as a batch is: a daemon that replaced it is sent
/// nothing, and the answer is [`CARD_CATALOG_DAEMON_REPLACED`]. A request that
/// names no process (`None`, or an empty id) is refused before the deck is
/// reached (PR #2491 audit, A1), answering [`CARD_CATALOG_DAEMON_UNNAMED`]:
/// without an identity there is nothing to tell a replacement by, so missing
/// identity never selects an unbound request.
pub(crate) async fn agent_card_catalog_edit_on(
    state: &DesktopState,
    deck_id: &str,
    instance_id: Option<&str>,
    edit: Option<dot_agent_deck::card_catalog::CatalogActionEdit>,
) -> Result<dot_agent_deck::card_catalog::EditableCardCatalog, String> {
    let deadline = crate::daemon_bridge::DECK_REPLY_TIMEOUT;
    let until = tokio::time::Instant::now() + deadline;
    let edits = edit.is_some();
    let Some(instance) = instance_id.filter(|id| !id.is_empty()) else {
        let unsent = if edits { "; nothing was saved" } else { "" };
        return Err(format!("{CARD_CATALOG_DAEMON_UNNAMED}{unsent}"));
    };
    let scope = crate::dto::DeckScope::resolve(Some(deck_id))?;
    let daemon = match tokio::time::timeout_at(until, state.daemon.trusted(scope.endpoint())).await
    {
        Ok(Ok(daemon)) => daemon,
        Ok(Err(error)) => return Err(safe_message(error)),
        Err(_) => {
            return Err(format!(
                "the deck could not be reached within {}s; nothing was saved",
                deadline.as_secs()
            ));
        }
    };
    daemon.require_compatible()?;
    let (unsent, unknown) = if edits {
        (
            "; nothing was saved".to_string(),
            format!("; {CARD_CATALOG_EDIT_MAY_HAVE_SAVED}, so check the list before saving again"),
        )
    } else {
        (String::new(), String::new())
    };
    // PR #2491 review (Qodo 4): bound, like a batch, to the daemon process
    // whose card actions the user was shown, so the `Hello` that would carry
    // the request refuses a daemon that replaced it and nothing is sent.
    let client = daemon
        .client
        .bound_to(Incarnation::from(Some(instance.to_string())));
    // PR #2491 review (Qodo 10): the connection and its `Hello` first, with
    // nothing of the edit written, so a failure or the bound running out here
    // says plainly that nothing was saved; only once the edit is being
    // written may it have been saved whatever became of the answer.
    let connection =
        match tokio::time::timeout_at(until, client.card_catalog_edit_connection()).await {
            Ok(Ok(Some(connection))) => connection,
            Ok(Ok(None)) => return Err(CARD_CATALOG_EDIT_UNSUPPORTED.to_string()),
            Ok(Err(ClientError::DaemonRestarted | ClientError::DaemonUnnamed)) => {
                return Err(format!("{CARD_CATALOG_DAEMON_REPLACED}{unsent}"));
            }
            Ok(Err(ClientError::Server(reason))) => return Err(safe_message(reason)),
            Ok(Err(error)) => return Err(safe_message(format!("{error}{unsent}"))),
            Err(_) => {
                return Err(format!(
                    "the deck did not answer within {}s{unsent}",
                    deadline.as_secs()
                ));
            }
        };
    match tokio::time::timeout_at(until, connection.send(edit)).await {
        Ok(Ok(catalog)) => Ok(catalog),
        Ok(Err(ClientError::Server(reason))) => Err(safe_message(reason)),
        Ok(Err(ClientError::Unanswered(detail))) => Err(safe_message(format!(
            "the deck's answer was lost or could not be read ({detail}){unknown}"
        ))),
        Ok(Err(error)) => Err(safe_message(format!("{error}{unknown}"))),
        Err(_) => Err(format!(
            "the deck did not answer within {}s{unknown}",
            deadline.as_secs()
        )),
    }
}

/// Issue #2399 re-review: the outcome of an executed entry — and, since issue
/// #2490, of a single press ([`agent_card_invoke_on`]) — whose fate the
/// bridge cannot confirm — the same word as the daemon's
/// [`dot_agent_deck::agent_cards::BATCH_UNKNOWN`], which a daemon answers for
/// an entry of a batch it started and cannot account for (codes `interrupted`
/// and `answer_not_kept`). From this bridge it carries
/// [`CODE_CARD_BATCH_NO_ANSWER`] when [`card_batch_reply_timeout`] ran out, and
/// [`CODE_CARD_BATCH_CONNECTION_LOST`] when the connection broke after the
/// request was written. The entry may have been delivered, may still be, or
/// may not be: a timeout can be spent before the request was written, so it is
/// not proof the request was sent either. It is neither `failed` ("not sent")
/// nor `delivered`.
pub(crate) const CARD_BATCH_UNKNOWN: &str = dot_agent_deck::agent_cards::BATCH_UNKNOWN;
/// The code an entry carries beside [`CARD_BATCH_UNKNOWN`] when the bound ran
/// out with no answer, whether or not the request had been written by then.
pub(crate) const CODE_CARD_BATCH_NO_ANSWER: &str = "no_answer";

/// The extra time an executed batch is allowed for each entry it names.
///
/// A daemon runs an execution's entries one after another and answers once,
/// after the last, so the wait grows with the batch. A prompt entry is an
/// in-memory post; a close waits for its agent to stop, which the daemon gives
/// a termination grace of seconds before it removes the agent's pane. Ten
/// seconds an entry is headroom over that, not a tuned value: the bound is
/// there so a daemon that took the request and went quiet does not hold the
/// dialog forever, not to hurry a daemon that is working.
pub(crate) const CARD_BATCH_ENTRY_ALLOWANCE: Duration = Duration::from_secs(10);

/// The longest one executed batch command takes, however many entries it
/// names (PR #2491 review): reaching and trusting the deck, then sending the
/// request and waiting for its answer, all within one deadline taken when the
/// command starts.
///
/// While it waits, the batch dialog holds the app (`useInertBackground`) and
/// refuses Cancel, `Escape` and voice's `close`, so the wait is a freeze of
/// the whole window; at [`CARD_BATCH_ENTRY_ALLOWANCE`] an entry alone, a
/// 256-entry batch would hold it for over 40 minutes. Three minutes is the
/// most of that freeze we accept. A working daemon's prompt entries are
/// in-memory posts that take milliseconds each. A close entry's own wait for
/// its agent to stop is bounded by the deck's termination grace (3 s,
/// `AGENT_TERMINATE_GRACE`), but the rest of a close (releasing the pane, a
/// kept worktree) is not bounded by it, so a batch of many closes on a loaded
/// host can run past the ceiling. Past it, every entry reads No answer, as
/// any unanswered batch does: the daemon keeps going, and each card's own
/// delivery history shows what it did.
pub(crate) const CARD_BATCH_EXECUTE_CEILING: Duration = Duration::from_secs(180);

/// How long the desktop waits for a daemon's answer to one batch request.
///
/// A preview reads the cards and sends nothing, so it is any round trip
/// ([`crate::daemon_bridge::DECK_REPLY_TIMEOUT`]). An execution is that plus
/// [`CARD_BATCH_ENTRY_ALLOWANCE`] for each entry it names (a repeated entry
/// counts, which only lengthens the wait), capped at
/// [`CARD_BATCH_EXECUTE_CEILING`].
pub(crate) fn card_batch_reply_timeout(
    mode: dot_agent_deck::agent_cards::CardBatchMode,
    entries: usize,
) -> Duration {
    match mode {
        dot_agent_deck::agent_cards::CardBatchMode::Preview => {
            crate::daemon_bridge::DECK_REPLY_TIMEOUT
        }
        dot_agent_deck::agent_cards::CardBatchMode::Execute => {
            let entries = u32::try_from(entries).unwrap_or(u32::MAX);
            crate::daemon_bridge::DECK_REPLY_TIMEOUT
                .saturating_add(CARD_BATCH_ENTRY_ALLOWANCE.saturating_mul(entries))
                .min(CARD_BATCH_EXECUTE_CEILING)
        }
    }
}

/// What an executed entry the daemon did not answer in `waited` says.
pub(crate) fn card_batch_no_answer_message(waited: Duration) -> String {
    format!(
        "the deck did not answer within {}s, so it is not known whether this agent got it; the deck may still deliver it. Check the agent before sending again",
        waited.as_secs()
    )
}

/// The code an executed entry carries beside [`CARD_BATCH_UNKNOWN`] when no
/// readable answer came back after the request was sent: the daemon closed
/// the connection, the reply was cut off, or it arrived and could not be read.
pub(crate) const CODE_CARD_BATCH_CONNECTION_LOST: &str = "connection_lost";
/// The code an executed entry carries beside `failed` when the request never
/// left the desktop: the deck could not be reached, its `Hello` failed, or the
/// desktop refused it before sending.
pub(crate) const CODE_CARD_BATCH_NOT_SENT: &str = "not_sent";
/// The code an entry carries when the daemon refused: the `Hello` the request
/// would have followed, or the whole request. The daemon refuses a whole
/// request only before it runs any entry; once an execution starts it answers
/// per entry. An executed entry carries it beside `failed`, a previewed one
/// beside `skipped`.
pub(crate) const CODE_CARD_BATCH_DECK_REFUSED: &str = "deck_refused";

/// What an executed entry says when the deck's answer was lost or could not be
/// read after the request was sent: the connection broke, the reply was cut
/// off, or it arrived and could not be decoded (`detail` is the client's own
/// words).
pub(crate) fn card_batch_connection_lost_message(detail: &str) -> String {
    format!(
        "the deck's answer was lost or could not be read after the request was sent ({detail}), so it is not known whether this agent got it. Check the agent before sending again"
    )
}

/// [`agent_card_invoke_batch`] minus the webview.
///
/// The whole command — acquiring the trusted link (waiting for the deck's
/// establishment gate, and a handshake when the held link is stale), then the
/// batch exchange — runs against one deadline, [`card_batch_reply_timeout`]
/// from when it starts (PR #2491 review). A preview sends nothing, so a deck
/// that cannot be reached, cannot be trusted or does not answer is an error,
/// and a deck that answered and declined the preview answers every entry
/// `skipped` with the reason, so the user reads why rather than that nobody
/// answered: a handshake classified incompatible, a `Hello` on another
/// attach protocol or one the desktop does not admit, a replaced daemon, an
/// older daemon without batches, or the request refused whole. An execution
/// answers every entry, and which outcome depends on what the bridge can
/// place:
///
/// - a failure known to come before the request was written (the deck could
///   not be reached or trusted, its `Hello` failed or was declined, it is a
///   successor of the daemon that listed the cards), and the daemon refusing
///   the whole request, make every entry `failed`: no entry ran. The daemon
///   refuses a whole request only before it runs any entry; an execution it
///   started answers per entry, an entry it cannot account for being
///   `unknown` with its own code, and that answer is passed on as it is. The
///   deadline running out while the link is still being acquired is one of
///   these: the request is written only after the link is held.
/// - a failure after it was written (the connection broke, the reply was cut
///   off or unreadable) makes every entry [`CARD_BATCH_UNKNOWN`] with
///   [`CODE_CARD_BATCH_CONNECTION_LOST`]: the daemon may have delivered it, or
///   be delivering it still, so "not sent" would be a claim nobody can make.
///   The client says which by answering [`ClientError::Unanswered`] for every
///   failure after the first byte of the request.
/// - the bound running out makes every entry [`CARD_BATCH_UNKNOWN`] with
///   [`CODE_CARD_BATCH_NO_ANSWER`] once the link is held. The bound does not
///   say whether the request was written before it ran out (a hung connect or
///   `Hello` of the exchange spends it too), so the outcome is unconfirmed
///   rather than sent.
///
/// Nothing is sent again: the user decides, from the cards, whether to.
async fn agent_card_invoke_batch_on(
    state: &DesktopState,
    deck_id: &str,
    instance_id: &str,
    action_id: &str,
    mode: dot_agent_deck::agent_cards::CardBatchMode,
    request_id: &str,
    entries: Vec<dot_agent_deck::agent_cards::CardBatchEntry>,
) -> Result<dot_agent_deck::agent_cards::CardBatchResult, String> {
    use dot_agent_deck::agent_cards::CardBatchMode;
    let every =
        |outcome: &str, code: &str, message: &str| dot_agent_deck::agent_cards::CardBatchResult {
            request_id: request_id.to_string(),
            entries: entries
                .iter()
                .map(|entry| dot_agent_deck::agent_cards::CardBatchOutcome {
                    pane_id: entry.pane_id.clone(),
                    agent_id: entry.agent_id.clone(),
                    outcome: outcome.into(),
                    code: Some(code.into()),
                    message: Some(safe_message(message)),
                    ..Default::default()
                })
                .collect(),
        };
    // One deadline for the whole command, the link's acquisition included.
    let deadline = match mode {
        CardBatchMode::Preview => card_batch_reply_timeout(mode, entries.len()),
        CardBatchMode::Execute => saving_card_timeout(
            action_id,
            entries.len(),
            card_batch_reply_timeout(mode, entries.len()),
        ),
    };
    let until = tokio::time::Instant::now() + deadline;
    let failed = dot_agent_deck::agent_cards::BATCH_FAILED;
    // The request was not written: a preview fails, an execution's entries
    // are each `failed` with `code`.
    let not_sent = |code: &str, error: &str| match mode {
        CardBatchMode::Preview => Err(safe_message(error)),
        CardBatchMode::Execute => Ok(every(failed, code, &format!("{error}; nothing was sent"))),
    };
    // The deck refused, and ran no entry: an execution's entries are each
    // `failed` (`unsent` says what was not done), a preview's each `skipped`,
    // with the deck's reason.
    let refused = |code: &str, reason: &str, unsent: &str| match mode {
        CardBatchMode::Preview => Ok(every(
            dot_agent_deck::agent_cards::BATCH_SKIPPED,
            code,
            &format!("{reason}; nothing is sent to this agent"),
        )),
        CardBatchMode::Execute => Ok(every(failed, code, &format!("{reason}; {unsent}"))),
    };
    // The deck answered and declined to take the request on this link: a
    // preview's entries are each `skipped` with the reason, an execution's
    // each `failed`, not sent.
    let declined = |error: &str| match mode {
        CardBatchMode::Preview => Ok(every(
            dot_agent_deck::agent_cards::BATCH_SKIPPED,
            CODE_CARD_BATCH_DECK_REFUSED,
            &format!("{error}; nothing is sent to this agent"),
        )),
        CardBatchMode::Execute => not_sent(CODE_CARD_BATCH_NOT_SENT, error),
    };
    let daemon = match crate::dto::DeckScope::resolve(Some(deck_id)) {
        Ok(scope) => {
            match tokio::time::timeout_at(until, state.daemon.trusted(scope.endpoint())).await {
                Ok(Ok(daemon)) => daemon,
                Ok(Err(error)) => return not_sent(CODE_CARD_BATCH_NOT_SENT, &error),
                Err(_) => {
                    return not_sent(
                        CODE_CARD_BATCH_NOT_SENT,
                        &format!(
                            "the deck could not be reached within {}s",
                            deadline.as_secs()
                        ),
                    );
                }
            }
        }
        Err(error) => return not_sent(CODE_CARD_BATCH_NOT_SENT, &error),
    };
    // The handshake was answered and classified incompatible.
    if let Err(error) = daemon.require_compatible() {
        return declined(&error);
    }
    let client = &daemon.client;
    // Issue #2620: an executed batch of an action that sends text is typed
    // into each agent's input box (or handed to its integration) when the
    // daemon offers it; a preview, an older daemon, and an action that sends
    // no text (a close) take the card verb as before.
    let reply = async {
        if mode == CardBatchMode::Execute {
            let typed = client
                .typed_card_action_batch(instance_id, mode, action_id, request_id, entries.clone())
                .await?;
            if let GatedQuery::Answered(result) = typed
                && !dot_agent_deck::typed_delivery::typed_batch_sends_no_text(&result)
            {
                return Ok(GatedQuery::Answered(result));
            }
        }
        client
            .invoke_card_action_batch(instance_id, mode, action_id, request_id, entries.clone())
            .await
    };
    let answer = match tokio::time::timeout_at(until, reply).await {
        Ok(Ok(answer)) => answer,
        Ok(Err(ClientError::DaemonRestarted | ClientError::DaemonUnnamed)) => {
            return refused(
                dot_agent_deck::agent_cards::CODE_DAEMON_REPLACED,
                "the deck's daemon was restarted after these cards were read",
                "nothing was sent",
            );
        }
        Ok(Err(ClientError::Unanswered(detail))) => {
            return match mode {
                CardBatchMode::Preview => Err(safe_message(format!(
                    "the deck's answer to the preview was lost or could not be read ({detail})"
                ))),
                CardBatchMode::Execute => Ok(every(
                    CARD_BATCH_UNKNOWN,
                    CODE_CARD_BATCH_CONNECTION_LOST,
                    &card_batch_connection_lost_message(&detail),
                )),
            };
        }
        // The `Hello` on the request's own connection was answered on another
        // attach protocol, or one this desktop does not admit: nothing was
        // sent.
        Ok(Err(error @ (ClientError::ProtocolMismatch { .. } | ClientError::NotAdmitted(_)))) => {
            return declined(&error.to_string());
        }
        // The daemon refused the `Hello` or the request: either way it ran no
        // entry, though the request itself may have reached it. The daemon
        // refuses a batch whole only before it runs any entry; once it runs
        // one, its answer is per entry and arrives as `Answered` below.
        Ok(Err(error @ ClientError::Server(_))) => {
            return refused(
                CODE_CARD_BATCH_DECK_REFUSED,
                &format!("the deck refused the request: {error}"),
                "nothing was delivered",
            );
        }
        // Every failure after the request's first byte is `Unanswered`, so
        // what is left failed before it: connecting, or the `Hello`.
        Ok(Err(error)) => return not_sent(CODE_CARD_BATCH_NOT_SENT, &error.to_string()),
        Err(_) => {
            return match mode {
                CardBatchMode::Preview => Err(safe_message(format!(
                    "the daemon took the connection but did not answer the preview within {}s",
                    deadline.as_secs()
                ))),
                CardBatchMode::Execute => Ok(every(
                    CARD_BATCH_UNKNOWN,
                    CODE_CARD_BATCH_NO_ANSWER,
                    &card_batch_no_answer_message(deadline),
                )),
            };
        }
    };
    match answer {
        GatedQuery::Answered(result) => Ok(result),
        GatedQuery::Unsupported => refused(
            "unsupported",
            "this deck's daemon does not support batch card actions; upgrade it to act on several cards at once",
            "nothing was sent",
        ),
    }
}

/// Has the selection moved since this receiver last observed it?
///
/// A named function rather than the one call inlined, because the two things
/// worth pinning about it are both decisions and neither is visible at the call
/// site (PRD #741, Greptile P1 on #1035).
///
/// **Polled rather than a second `select!` arm on the sleep**, and that is the
/// stronger of the two: an arm would only cover the window it is racing, while
/// one poll immediately before the emit covers *everything* since the last
/// observation — the drain, the sleep, and the snapshot decision itself.
///
/// **An error reads as `false`, not as a reason to end the watch.**
/// [`tokio::sync::watch::Receiver::has_changed`] errors only when every sender
/// is gone, which cannot happen while `DesktopState` is alive; and an arm that
/// took the error as "changed" would complete immediately and forever, spinning
/// the loop instead of coalescing it.
///
/// Returning without marking the value seen is correct: the caller runs
/// `selection.mark_unchanged()` before the next subscription, so the next
/// `watch_one_subscription` starts from the generation actually in force.
fn selection_moved_since_last_seen(selection: &tokio::sync::watch::Receiver<u64>) -> bool {
    selection.has_changed().unwrap_or(false)
}

/// Apply every event already queued, without waiting for another.
fn drain_pending(
    app: &AppHandle,
    endpoint: &Endpoint,
    view: &mut AgentView,
    events: &mut tokio::sync::mpsc::Receiver<BroadcastMsg>,
) {
    while let Ok(msg) = events.try_recv() {
        emit_daemon_event(app, endpoint, &msg);
        view.apply(&msg);
    }
}

/// One daemon broadcast, forwarded to the webview **stamped with the deck it
/// came from** (PRD #742 M3).
///
/// # The stamp
///
/// `BroadcastMsg` carries no deck id and this event was emitted unwrapped, so
/// "which deck is this event from" was answerable only by "there is exactly
/// one". With a watcher per observed deck that stops being true, and the raw
/// event stream would have stayed single-deck under a multi-deck view — the
/// drawer's evidence list and its handoff edges are both built from this stream.
///
/// # Additive on the wire, deliberately
///
/// `deck` is **flattened beside** the message rather than wrapping it, so the
/// payload keeps `kind` and every snake_case `AgentEvent` field exactly where
/// `desktop/src/lib/daemonEvents.ts` reads them today. A wrapper would have been
/// a frontend change, and the frontend is M4's.
///
/// The value is [`crate::dto::deck_wire_id`]'s — the same token
/// `connection.deckId` carries, which is what `bridge.ts` keys `daemonId` on —
/// so a consumer can key an event to the group that a snapshot put on screen
/// without a second naming scheme to keep in step.
///
/// **PRD #742 M5 moved it off `deck_path_text`, and the move is the point.**
/// That was `Endpoint::describe()`, which renders neither the remote socket
/// path, the identity file nor the jump host — so two decks differing only in
/// one of those stamped their events identically, and the webview's
/// "is this event from the deck the screen is on" filter answered yes for the
/// wrong machine's events. The stamp has to track whatever the snapshot's key
/// is, or the filter compares two different naming schemes.
///
/// # Unguarded, and stated rather than glossed
///
/// **No test asserts this**, and none can without a production refactor this
/// milestone declined. Reaching an emit needs an `AppHandle`, which needs a
/// running Tauri app; `tauri::test::MockRuntime` exists as a dev-dependency, but
/// this chain names the concrete `AppHandle<Wry>` throughout, so driving it from
/// a mock app means making `ensure_snapshot_watchers`, `emit_snapshot`,
/// [`watch_one_subscription`], `refresh_and_emit` and [`drain_pending`] generic
/// over `R: Runtime` — a real refactor with headless risk, and not M3's. What a
/// reader should check by hand is one line: with two decks observed, every
/// `desktop://daemon-event` payload in the webview console carries a `deck`
/// equal to the `connection.deckId` of the deck that emitted it.
fn emit_daemon_event(app: &AppHandle, endpoint: &Endpoint, msg: &BroadcastMsg) {
    let _ = app.emit("desktop://daemon-event", DeckStamped::new(endpoint, msg));
}

/// The `desktop://daemon-event` payload: one [`BroadcastMsg`], flattened, with
/// the deck it came from beside it. See [`emit_daemon_event`].
///
/// A named type at module scope rather than a local inside the emit, so that the
/// one half of this change a test **can** reach is reachable: the emit needs a
/// running Tauri app, but the wire shape does not, and the wire shape is what
/// would break `desktop/src/lib/daemonEvents.ts` if `flatten` did not do what
/// this is relying on it to do. Pinned by
/// [`tests::a_stamped_daemon_event_adds_the_deck_and_moves_nothing_else`].
#[derive(Clone, serde::Serialize)]
struct DeckStamped<'a> {
    deck: String,
    #[serde(flatten)]
    event: &'a BroadcastMsg,
}

impl<'a> DeckStamped<'a> {
    fn new(endpoint: &Endpoint, event: &'a BroadcastMsg) -> Self {
        Self {
            deck: crate::dto::deck_wire_id(endpoint),
            event,
        }
    }
}

#[tauri::command]
async fn desktop_get_snapshot(
    app: AppHandle,
    webview: Webview,
    state: State<'_, DesktopState>,
) -> Result<DesktopSnapshot, String> {
    ensure_main_webview(&webview)?;
    Ok(refresh_and_emit(&app, &state.daemon).await)
}

/// PRD #1223 M4: one directory of the deck `deck_id` names, for the New agent
/// dialog's directory step.
///
/// `path` is one the daemon listed (a listing's `path`, `parent` or an entry's
/// `path`), and it goes to the daemon **verbatim**; the
/// reply's canonical spelling is what the dialog carries from then on. `None`
/// asks for the daemon user's home directory. Nothing here derives a path —
/// not a parent by trimming, not a child by joining.
///
/// A deck that predates the verb answers [`DesktopDirectoryListing::Unsupported`]
/// rather than an error. The dialog does not ask one: the connection's
/// `new_agent_reason` disables it at the deck step (PRD #1223 U1).
///
/// `options` (issue #1240) are sent only to a deck that honours them; the
/// dialog asks only such a deck (the connection's `listing_options`), and a
/// deck that does not is refused here in a sentence rather than answered as
/// though it could not list at all.
#[tauri::command]
async fn desktop_list_directories(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    path: Option<String>,
    options: Option<DesktopListingOptions>,
) -> Result<DesktopDirectoryListing, String> {
    ensure_main_webview(&webview)?;
    list_directories_on(&state, &deck_id, path, options.unwrap_or_default()).await
}

/// PRD #2119: the desktop's answer to Generate config — `sent` with the
/// posted message's id, `unsupported` for a daemon that predates the verb, or
/// `failed` — each carrying the sentence the TUI shows for the same outcome
/// (`dot_agent_deck::daemon_client`), so the two clients say the same thing.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct DesktopGenerateConfigResult {
    outcome: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    message_id: Option<String>,
    message: String,
}

impl DesktopGenerateConfigResult {
    fn failed(reason: &dyn std::fmt::Display) -> Self {
        Self {
            outcome: "failed",
            message_id: None,
            message: safe_message(dot_agent_deck::daemon_client::config_gen_failed_message(
                reason,
            )),
        }
    }
}

/// PRD #2119: ask the daemon that owns agent `agent_id` (in `pane_id`) to post
/// the configuration-generation request to that agent's inbox. The daemon
/// composes the request; this sends no prompt. The deck comes from the
/// request, never the selection, and the request is bound to `incarnation`,
/// the daemon process that listed the agent when the confirmation opened, so a
/// successor that reused the id is sent nothing.
///
/// Every outcome, a refusal included, comes back as a
/// [`DesktopGenerateConfigResult`] rather than an error, so the webview shows
/// the shared sentence. A daemon that does not advertise the verb is answered
/// `unsupported` without being sent anything — no generic inbox post stands in
/// for it (CLAUDE.md rule 18).
///
/// Generic over the Tauri runtime so a test registers this very command on
/// `tauri::test::MockRuntime` and invokes it over IPC.
#[tauri::command]
async fn desktop_generate_config<R: tauri::Runtime>(
    webview: Webview<R>,
    state: State<'_, DesktopState>,
    deck_id: String,
    agent_id: String,
    pane_id: String,
    incarnation: Option<String>,
) -> Result<DesktopGenerateConfigResult, String> {
    ensure_main_webview(&webview)?;
    Ok(generate_config_on(
        &state,
        &deck_id,
        &agent_id,
        &pane_id,
        &Incarnation::from(incarnation),
    )
    .await)
}

/// Issue #2454: tell the daemon that owns agent `agent_id` (in `pane_id`) on
/// deck `deck_id` that the user opened it — its full-window pane or its
/// overlay — which deals with the `waiting`, `done` or `failed` reason its card
/// report raised. Bound to `incarnation`, the daemon process that listed the
/// agent, so a successor that reused the ids is sent nothing. A daemon that
/// does not advertise the verb is sent nothing either, and its cards keep the
/// reason until the agent publishes again, and that is an `Ok`. A failure or a
/// daemon that does not answer in time is an `Err`, which the webview tries
/// again a few times while the agent stays open.
#[tauri::command]
async fn desktop_agent_opened(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    agent_id: String,
    pane_id: String,
    incarnation: Option<String>,
) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    validate_agent_id(&agent_id)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    let client = daemon.client.bound_to(Incarnation::from(incarnation));
    let request = client.agent_opened(&pane_id, Some(&agent_id));
    match tokio::time::timeout(crate::daemon_bridge::DECK_REPLY_TIMEOUT, request).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(error)) => Err(safe_message(error.to_string())),
        Err(_) => Err(safe_message(
            dot_agent_deck::daemon_client::ClientError::TimedOut(
                crate::daemon_bridge::DECK_REPLY_TIMEOUT,
            )
            .to_string(),
        )),
    }
}

/// [`desktop_generate_config`] minus the webview.
async fn generate_config_on(
    state: &DesktopState,
    deck_id: &str,
    agent_id: &str,
    pane_id: &str,
    incarnation: &Incarnation,
) -> DesktopGenerateConfigResult {
    use dot_agent_deck::daemon_client::{CONFIG_GEN_SENT_MESSAGE, CONFIG_GEN_UPGRADE_MESSAGE};
    if let Err(error) = validate_agent_id(agent_id) {
        return DesktopGenerateConfigResult::failed(&error);
    }
    let scope = match crate::dto::DeckScope::resolve(Some(deck_id)) {
        Ok(scope) => scope,
        Err(error) => return DesktopGenerateConfigResult::failed(&error),
    };
    let daemon = match state.daemon.trusted(scope.endpoint()).await {
        Ok(daemon) => daemon,
        Err(error) => return DesktopGenerateConfigResult::failed(&error),
    };
    if let Err(error) = daemon.require_compatible() {
        return DesktopGenerateConfigResult::failed(&error);
    }
    let client = daemon.client.bound_to(incarnation.clone());
    let request = client.generate_config(pane_id, Some(agent_id));
    match tokio::time::timeout(crate::daemon_bridge::DECK_REPLY_TIMEOUT, request).await {
        Ok(Ok(GatedQuery::Answered(message_id))) => DesktopGenerateConfigResult {
            outcome: "sent",
            message_id: Some(message_id),
            message: CONFIG_GEN_SENT_MESSAGE.to_string(),
        },
        Ok(Ok(GatedQuery::Unsupported)) => DesktopGenerateConfigResult {
            outcome: "unsupported",
            message_id: None,
            message: CONFIG_GEN_UPGRADE_MESSAGE.to_string(),
        },
        Ok(Err(error)) => DesktopGenerateConfigResult::failed(&error),
        // The shared client's timeout sentence, so the TUI (which waits the
        // same budget) says the same words.
        Err(_) => DesktopGenerateConfigResult::failed(
            &dot_agent_deck::daemon_client::ClientError::TimedOut(
                crate::daemon_bridge::DECK_REPLY_TIMEOUT,
            ),
        ),
    }
}

/// Issue #1240: the refusal for listing options sent to a deck that does not
/// advertise them. Unreachable from the dialog, which offers the options only
/// where the connection says the deck honours them.
const LISTING_OPTIONS_UNSUPPORTED: &str = "This daemon cannot show hidden or symlinked directories, or filter a listing past its limit. Upgrade the daemon to use them.";

/// PRD #1223 M4: what the New agent form needs to know about the deck
/// `deck_id` names — its default command, its agent registry, the authoring
/// kinds it can compose — plus that deck's last command.
///
/// The last command comes from the deck itself when it keeps one (issue #1540,
/// [`LastCommandKeeper::Daemon`]), so the TUI's form and this dialog offer the
/// same value and it survives a restart of the app. Against a deck that does
/// not, it is the command this app last started an agent with there, from
/// [`DesktopState::last_command`]. Either way it is that deck's own value:
/// one deck's command is never offered for another.
///
/// A deck that predates the query answers
/// [`DesktopNewAgentOptions::Unsupported`], carrying this app's own compiled
/// registry for the form to offer instead, labelled as such.
#[tauri::command]
async fn desktop_new_agent_options(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
) -> Result<DesktopNewAgentOptions, String> {
    ensure_main_webview(&webview)?;
    new_agent_options_on(&state, &deck_id).await
}

/// [`desktop_list_directories`] minus the webview, so a test can drive it
/// against real daemons.
///
/// # The deck comes from the request, never from the selection
///
/// For [`start_agent_action`]'s reason, and it is the same function doing it:
/// [`crate::dto::DeckScope::resolve`] matches the id against the observed set,
/// so a deck that left the fleet mid-flow is refused with that function's
/// error — which the dialog reads as "go back to the deck step" — and nothing
/// is ever asked of whichever deck happens to be selected.
///
/// A path gets the string-shape check [`validate_pasted_project_path`] applies
/// before spending a round trip on it; it touches no filesystem. The dialog
/// only sends paths a deck listed, so this is defence in depth (audit D2).
async fn list_directories_on(
    state: &DesktopState,
    deck_id: &str,
    path: Option<String>,
    options: DesktopListingOptions,
) -> Result<DesktopDirectoryListing, String> {
    if let Some(path) = path.as_deref() {
        validate_pasted_project_path(path)?;
    }
    let scope = crate::dto::DeckScope::resolve(Some(deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    let options = dot_agent_deck::daemon_protocol::DirectoryListingOptions {
        include_hidden: options.include_hidden,
        include_symlinks: options.include_symlinks,
        // An empty filter filters nothing, so it is not sent: it would ask a
        // deck without the options for something it could answer anyway.
        filter: options.filter.filter(|filter| !filter.is_empty()),
    };
    let answer = daemon
        .client
        .list_directories(path.as_deref(), &options)
        .await
        .map_err(|error| safe_message(error.to_string()))?;
    let listing = match answer {
        GatedQuery::Answered(listing) => listing,
        GatedQuery::Unsupported => {
            // The verb is there and the options are not: say so, rather than
            // reporting a deck that lists as one that cannot.
            let lists = daemon
                .client
                .capabilities()
                .await
                .is_ok_and(|capabilities| {
                    capabilities.supports(dot_agent_deck::daemon_protocol::CAP_LIST_DIRECTORIES)
                });
            if lists && !options.is_default() {
                return Err(LISTING_OPTIONS_UNSUPPORTED.to_string());
            }
            return Ok(DesktopDirectoryListing::Unsupported);
        }
    };
    Ok(DesktopDirectoryListing::listing(
        listing.path,
        listing.parent,
        listing
            .entries
            .into_iter()
            .map(|entry| (entry.name, entry.path, entry.is_project, entry.is_symlink)),
        listing.truncated,
    ))
}

/// Issue #2663: the installation docs, which Add a deck's "no supported agent"
/// note links to. A fixed address, so nothing the webview sends becomes one.
const INSTALL_DOCS_URL: &str = "https://deck.devopstoolkit.ai/docs/installation/";

/// Open [`INSTALL_DOCS_URL`] in the user's browser. Answers the sentence to
/// show when no browser could be started, and nothing when one was.
#[tauri::command]
async fn desktop_open_install_docs(webview: Webview) -> Result<Option<String>, String> {
    ensure_main_webview(&webview)?;
    tokio::task::spawn_blocking(|| {
        use dot_agent_deck::system_browser::{LAUNCH_GRACE, open_with_platform_opener};
        open_with_platform_opener(INSTALL_DOCS_URL, LAUNCH_GRACE)
            .err()
            .map(|_| format!("No browser could be opened. The installation docs are at {INSTALL_DOCS_URL}, or run `dot-agent-deck docs installation` in a terminal."))
    })
    .await
    .map_err(|error| format!("Could not open the installation docs: {error}"))
}

/// PRD #2737: the longest address a Fleet page's link button may hand the
/// browser, in bytes.
const FLEET_PAGE_URL_MAX_BYTES: usize = 4096;

/// PRD #2737: the address a Fleet page's link button names, when it is one
/// the user's browser may be handed: an absolute `http` or `https` URL with a
/// host and no credentials, at most [`FLEET_PAGE_URL_MAX_BYTES`] long. Why
/// not, otherwise, as the sentence the page's progress shows.
fn fleet_page_address(url: &str) -> Result<tauri::Url, String> {
    if url.len() > FLEET_PAGE_URL_MAX_BYTES {
        return Err("Nothing was opened: the page's address is too long.".into());
    }
    let parsed = tauri::Url::parse(url.trim())
        .map_err(|_| "Nothing was opened: the page's button names no web address.".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(
            "Nothing was opened: only http and https addresses open in your browser.".into(),
        );
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Nothing was opened: the address carries a user name or password.".into());
    }
    // Parsing percent-encodes what is not ASCII, so the address handed on
    // can be longer than the one the page named.
    if parsed.as_str().len() > FLEET_PAGE_URL_MAX_BYTES {
        return Err("Nothing was opened: the page's address is too long.".into());
    }
    Ok(parsed)
}

/// PRD #2737: open the web page a button of a dispatcher's Fleet page names
/// in the user's browser, through the platform opener the app uses for its
/// other links. Only an address [`fleet_page_address`] accepts reaches it.
/// Answers the sentence to show when nothing opened, and nothing when the
/// browser was started.
#[tauri::command]
async fn desktop_open_web_page(webview: Webview, url: String) -> Result<Option<String>, String> {
    ensure_main_webview(&webview)?;
    let address = match fleet_page_address(&url) {
        Ok(address) => address,
        Err(why) => return Ok(Some(why)),
    };
    tokio::task::spawn_blocking(move || {
        use dot_agent_deck::system_browser::{LAUNCH_GRACE, open_with_platform_opener};
        open_with_platform_opener(address.as_str(), LAUNCH_GRACE)
            .err()
            .map(|error| format!("Your browser did not open: {error}"))
    })
    .await
    .map_err(|error| format!("Could not open the page: {error}"))
}

/// [`desktop_new_agent_options`] minus the webview. Resolves its deck exactly
/// as [`list_directories_on`] does.
async fn new_agent_options_on(
    state: &DesktopState,
    deck_id: &str,
) -> Result<DesktopNewAgentOptions, String> {
    let scope = crate::dto::DeckScope::resolve(Some(deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    let answer = daemon
        .client
        .new_agent_options()
        .await
        .map_err(|error| safe_message(error.to_string()))?;
    let keeper = daemon
        .client
        .last_command_keeper()
        .await
        .map_err(|error| safe_message(error.to_string()))?;
    let last_command = match (&answer, keeper) {
        // Issue #1540: the deck keeps it, so its answer is the value — even
        // when that is "none", because this app records nothing for such a
        // deck and an in-memory value here could only be stale.
        (GatedQuery::Answered(options), LastCommandKeeper::Daemon) => options.last_command.clone(),
        _ => state.last_command(&scope.identity()),
    };
    // PRD #2662 M2: the same question the TUI's form asks.
    let substrate = match &answer {
        GatedQuery::Answered(options) => daemon
            .client
            .offers_substrate(options)
            .await
            .map_err(|error| safe_message(error.to_string()))?,
        GatedQuery::Unsupported => false,
    };
    // PRD #2662 M5c: Set up Substrate… and the deck's default, as the TUI's
    // form asks them, and the notice for a daemon that predates Substrate.
    let (substrate_setup, default_runs_in) = match &answer {
        GatedQuery::Answered(options) => {
            let offers_setup = daemon
                .client
                .offers_substrate_setup(options)
                .await
                .map_err(|error| safe_message(error.to_string()))?;
            crate::dto::substrate_placement(
                options.substrate.as_ref(),
                options.substrate_setup.as_ref(),
                substrate,
                offers_setup,
            )
        }
        GatedQuery::Unsupported => (None, None),
    };
    let (substrate_notice, substrate_roles_notice) = crate::dto::substrate_notices(
        daemon
            .client
            .predates_substrate()
            .await
            .map_err(|error| safe_message(error.to_string()))?,
    );
    Ok(match answer {
        GatedQuery::Answered(options) => DesktopNewAgentOptions::Deck {
            default_command: options.default_command,
            default_dir: options.default_dir,
            agents: options
                .agents
                .into_iter()
                .map(|agent| {
                    DesktopAgentOption::new(agent.id, &agent.display_name, agent.default_command)
                })
                .collect(),
            authoring_kinds: options.authoring_kinds,
            last_command,
            installed_agents: options.installed_agents,
            substrate,
            substrate_setup,
            default_runs_in,
            substrate_notice,
            substrate_roles_notice,
        },
        GatedQuery::Unsupported => DesktopNewAgentOptions::Unsupported {
            desktop_agents: desktop_agent_registry(),
            last_command,
            substrate_notice,
            substrate_roles_notice,
        },
    })
}

/// PRD #1223 M6: the orchestrations the New agent form can offer for `path` on
/// the deck `deck_id` names — that deck's `ResolveProject` answer.
///
/// `path` is the directory the form was opened on: one the deck listed, or one
/// the user typed. An ordinary directory is
/// [`DesktopNewAgentOrchestrations::NotProject`], not an error, because the
/// deck's refusal for it is the deliberately generic `unresolved` one; a deck
/// that cannot launch from this flow is
/// [`DesktopNewAgentOrchestrations::Unsupported`] with the reason.
#[tauri::command]
async fn desktop_new_agent_orchestrations(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    path: String,
) -> Result<DesktopNewAgentOrchestrations, String> {
    ensure_main_webview(&webview)?;
    new_agent_orchestrations_on(&state, &deck_id, &path).await
}

/// Why a deck cannot launch an orchestration from the New agent form, or
/// `None` when it can (PRD #1223 M6).
///
/// Three reasons, in this order. The deck lacks the project verbs, which the
/// connection already words as `projectActionsReason` — the sentence the Runs
/// screen shows. Or it lacks `prepared-role-command`, so it could not run a
/// role's configured command. Or it lacks `on-demand-orchestration` (issue
/// #929), so it would start every role of an `on_demand = true` orchestration
/// at once, and this app cannot tell which orchestrations set that flag.
///
/// [`start_orchestration_on`] asks this before `PrepareOrchestration` is sent,
/// so a launch refused for the third reason writes nothing and starts no role.
/// It keeps a second check of the prepared `on_demand` flag after preparing.
///
/// **A presentation read, not the gate.** It decides whether to offer the chips
/// and whether a launch is worth preparing at all — a preparation publishes the
/// coordinator context, which a deck that cannot then start the roles should
/// not be asked to write. What decides whether the flag is ever SENT is
/// [`DaemonClient::start_prepared_role`], from its own fresh handshake, so a
/// set captured here that has since gone stale can offer a chip without being
/// what decides the send.
async fn orchestration_launch_unavailable(
    daemon: &crate::daemon_bridge::TrustedDaemon,
) -> Result<Option<String>, String> {
    if let Some(reason) = daemon.connection().project_actions_reason {
        return Ok(Some(reason));
    }
    // Bounded (PRD #1223 audit F4): a handle whose cached set was invalidated
    // handshakes again here, and the launch that asks cannot be closed while
    // it waits.
    let capabilities = crate::daemon_bridge::bounded_reply(
        "the capability handshake",
        daemon.client.capabilities(),
    )
    .await?;
    if !capabilities.supports(dot_agent_deck::daemon_protocol::CAP_PREPARED_ROLE_COMMAND) {
        return Ok(Some(CONFIGURED_ROLE_COMMAND_UNSUPPORTED.to_string()));
    }
    Ok(
        (!capabilities.supports(dot_agent_deck::daemon_protocol::CAP_ON_DEMAND_ORCHESTRATION))
            .then(|| ON_DEMAND_ORCHESTRATION_UNSUPPORTED.to_string()),
    )
}

/// [`desktop_new_agent_orchestrations`] minus the webview. Resolves its deck
/// exactly as [`list_directories_on`] does, so a deck that left the fleet is
/// refused with `DeckScope::resolve`'s error and nothing is asked of any other.
async fn new_agent_orchestrations_on(
    state: &DesktopState,
    deck_id: &str,
    path: &str,
) -> Result<DesktopNewAgentOrchestrations, String> {
    validate_pasted_project_path(path)?;
    let scope = crate::dto::DeckScope::resolve(Some(deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    if let Some(reason) = orchestration_launch_unavailable(&daemon).await? {
        return Ok(DesktopNewAgentOrchestrations::Unsupported { reason });
    }
    match daemon.client.resolve_project(path).await {
        Ok(project) => Ok(DesktopNewAgentOrchestrations::Project(
            map_resolved_project(project),
        )),
        // The resolve verb's one generic refusal: "not a project on this deck",
        // which is an answer here. Every other refusal is a real error.
        Err(ClientError::Server(message))
            if message.starts_with(&format!(
                "{}:",
                dot_agent_deck::daemon_protocol::PROJECT_ERR_UNRESOLVED
            )) =>
        {
            Ok(DesktopNewAgentOrchestrations::NotProject)
        }
        Err(error) => Err(safe_message(error.to_string())),
    }
}

/// Issue #1490: start the daemon of deck `deck_id` (the selected deck when
/// absent), wherever it lives — on this machine, or on a remote deck's host
/// over ssh with the deck's own ssh details and socket — through the shared
/// `dot_agent_deck::daemon_start` procedure, then connect to it as usual.
///
/// Resolves once the deck is connected, with what the start did and the deck's
/// snapshot. Rejects when it is not: with the start's own failure in the
/// user's terms (host unreachable, ssh login refused, `dot-agent-deck` not
/// installed there, the daemon not answering at the deck's socket) as
/// `{ message, failure, detail }`, or with a bare sentence for a daemon that
/// runs and still did not connect ([`crate::dto::DesktopStartDaemonError`]).
#[tauri::command]
async fn desktop_start_daemon(
    app: AppHandle,
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: Option<String>,
) -> Result<crate::dto::StartDaemonResultDto, crate::dto::DesktopStartDaemonError> {
    use dot_agent_deck::daemon_start::StartOutcome;

    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(deck_id.as_deref())?;
    let endpoint = scope.endpoint().clone();
    let host = dot_agent_deck::daemon_start::host_label(&endpoint);
    let (outcome, snapshot) =
        crate::daemon_bridge::start_and_snapshot(&endpoint, &state.daemon).await;
    emit_snapshot(&app, &snapshot);
    ensure_snapshot_watchers(&app, &state);
    let outcome = match outcome {
        StartOutcome::Failed(problem) => {
            return Err(crate::dto::DesktopStartDaemonError::Failed(
                crate::dto::DesktopStartFailure::new(&problem),
            ));
        }
        StartOutcome::Started => "started",
        StartOutcome::AlreadyRunning => "already-running",
    };
    if snapshot.connection.status != ConnectionStatus::Connected {
        return Err(crate::dto::DesktopStartDaemonError::Message(safe_message(
            format!(
                "The daemon is running on {host}, but the app could not connect to it: {}",
                snapshot
                    .connection
                    .error
                    .as_deref()
                    .unwrap_or("it did not respond as expected")
            ),
        )));
    }
    Ok(crate::dto::StartDaemonResultDto {
        outcome,
        host: safe_message(host),
        snapshot,
    })
}

#[tauri::command]
async fn desktop_bootstrap(
    app: AppHandle,
    webview: Webview,
    state: State<'_, DesktopState>,
    options: Option<BootstrapOptions>,
) -> Result<DesktopSnapshot, String> {
    ensure_main_webview(&webview)?;
    let options = options.unwrap_or_default();
    let snapshot = bootstrap(&options, &state.daemon).await;
    emit_snapshot(&app, &snapshot);
    ensure_snapshot_watchers(&app, &state);
    ensure_explicit_start_connected(options.start_if_missing, &snapshot)?;
    Ok(snapshot)
}

/// Reconnect the one deck named by `deck_id`, and leave every other deck alone
/// (issue #1994).
///
/// The webview's per-deck Reconnect, the button on a deck's own banner or
/// dashboard section. [`desktop_bootstrap`] stays the whole-fleet statement the
/// app starts from, and Refresh and an `[endpoints]` save still use it.
///
/// The deck is resolved against the observed set, as `desktop_start_daemon`
/// resolves its own: an id this app is not observing is refused before any
/// deck is contacted.
#[tauri::command]
async fn desktop_reconnect_deck(
    app: AppHandle,
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
) -> Result<DesktopSnapshot, String> {
    ensure_main_webview(&webview)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let snapshot = crate::daemon_bridge::reconnect_and_snapshot(&scope, &state).await?;
    emit_snapshot(&app, &snapshot);
    ensure_snapshot_watchers(&app, &state);
    Ok(snapshot)
}

#[tauri::command]
// Nine, and the shape is the IPC boundary's rather than a design choice: Tauri
// deserialises a command's arguments from the webview's payload by NAME, so each
// wire field has to be a parameter. Grouping them into a struct would change the
// JSON the frontend sends, not the number of things being passed.
#[allow(clippy::too_many_arguments)]
async fn desktop_terminal_attach(
    app: AppHandle,
    webview: Webview,
    state: State<'_, DesktopState>,
    // PRD #1105 — the deck this agent is on, so the attach resolves THAT deck's
    // link through `DaemonLinks` instead of the process-global selected
    // endpoint. Agent ids are per-daemon monotonic integers, so without it an
    // attach for an agent on build-box streamed whatever `planner` the selected
    // deck happened to be running.
    //
    // Optional on the wire, and `None` means the selected deck — the behaviour
    // every caller had before this. The webview always names one; see
    // `terminal::endpoint_for_deck` for why the value is resolved against the
    // observed set rather than trusted as an address.
    deck_id: Option<String>,
    agent_id: String,
    on_output: Channel<Response>,
    // PRD #882 — the geometry this tile measured, declared so the agent is sized
    // to the smallest pane among every client watching it. Optional: a caller
    // with nothing measured yet (or the browser preview) declares nothing and
    // constrains nothing.
    rows: Option<u16>,
    cols: Option<u16>,
    // PRD #1666 part 2 (G-fix5): the card's `DesktopAgent::incarnation`, the
    // daemon process that listed the agent. The attach is bound to it; absent,
    // it names no process and the attach is refused.
    incarnation: Option<String>,
) -> Result<TerminalAttachResult, String> {
    ensure_main_webview(&webview)?;
    let viewport = match (rows, cols) {
        (Some(rows), Some(cols)) => Some((rows, cols)),
        // Both or neither: half a viewport is a caller bug, and guessing the
        // missing axis would register a constraint nobody asked for.
        _ => None,
    };
    terminal::attach(
        &app,
        &state,
        deck_id,
        agent_id,
        Incarnation::from(incarnation),
        on_output,
        viewport,
    )
    .await
}

#[tauri::command]
async fn desktop_terminal_write(
    webview: Webview,
    state: State<'_, DesktopState>,
    session_id: String,
    data: Vec<u8>,
) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    terminal::write(&state, &session_id, &data).await
}

#[tauri::command]
async fn desktop_terminal_resize(
    webview: Webview,
    state: State<'_, DesktopState>,
    session_id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    terminal::resize(&state, &session_id, cols, rows).await
}

/// PRD #2662 M4: whether this session's terminal is on screen (shown) or
/// kept attached off screen (warm).
#[tauri::command]
async fn desktop_terminal_set_shown(
    webview: Webview,
    state: State<'_, DesktopState>,
    session_id: String,
    shown: bool,
) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    terminal::set_shown(&state, &session_id, shown).await
}

#[tauri::command]
async fn desktop_terminal_detach(
    webview: Webview,
    state: State<'_, DesktopState>,
    session_id: String,
) -> Result<bool, String> {
    ensure_main_webview(&webview)?;
    terminal::detach(&state, &session_id).await
}

/// Which of the app's experimental surfaces to show (issue #1198) — the
/// desktop process's own flag, through one `features::show_desktop_*` wrapper
/// per surface. The webview asks once at startup; the flag itself is resolved
/// once, by [`init_features`], so restarting the app is how it changes.
#[tauri::command]
async fn desktop_features(webview: Webview) -> Result<dto::DesktopFeatures, String> {
    ensure_main_webview(&webview)?;
    Ok(dto::DesktopFeatures::current())
}

/// Resolve the desktop process's experimental flag (issue #1198). Until this
/// runs every `show_desktop_*` wrapper reads the default, OFF.
///
/// From this process's environment ONLY — `DOT_AGENT_DECK_EXPERIMENTAL`, and
/// the file `DOT_AGENT_DECK_FEATURES_CONFIG` names outright — through
/// `features::init_from_process_env`. There is deliberately no walk up from the
/// working directory for a `.dot-agent-deck.toml`, which is what the TUI and
/// the daemon do: that is a client-side project guess, exactly what PRD #819
/// removed from this crate and linkage-check rule 12 refuses here. A remote
/// deck's project is on another machine, and a Finder-launched app's working
/// directory is `/`. `docs/develop/experimental-flag.md` says how a packaged
/// app is given either variable.
fn init_features() {
    dot_agent_deck::features::init_from_process_env();
}

/// Read the desktop app's own settings document, and where it lives (PRD #803).
///
/// A standalone command rather than a `DesktopAction`, for the same reason the
/// terminal commands are: every `DesktopAction` ends in `refresh_and_emit`, so
/// routing a settings read through it would make reading a local TOML file cost
/// a `ListAgents` round-trip over the daemon socket — at launch, before the
/// daemon is necessarily up — and return the answer inside a snapshot that has
/// nowhere to put it. Settings are client-owned; nothing here touches the
/// daemon.
#[tauri::command]
async fn desktop_get_settings(
    webview: Webview,
    voice_state: State<'_, VoiceState>,
) -> Result<settings::DesktopSettingsSnapshot, String> {
    ensure_main_webview(&webview)?;
    // Issue #2663: read while holding the saves' order and stamped after the
    // read, so the revision orders with the contents — see
    // `settings::load_snapshot_in_order`.
    settings::load_snapshot_in_order(&voice_state.saves, settings::load_snapshot).await
}

/// Persist the desktop app's settings document and return what was written.
///
/// The whole document crosses the bridge, so the webview's read-modify-write is
/// one round trip and the file on disk is always a document this build's schema
/// produced.
///
/// # `base` is what the edit was made against (issue #828)
///
/// The webview sends the document it was showing when the user changed
/// something alongside the changed one, and only the difference is written —
/// so another app window's save, or a hand edit, made since this window loaded
/// is not overwritten by this window's stale copy of fields it never touched.
/// [`settings::save_to`] has the reasoning. Absent, the whole document is
/// authoritative, which is what every save did before.
///
/// # The reply is the disk, not the input
///
/// It used to echo the document it was **given**. Since #828 it returns the
/// merge result as written, which differs from the input exactly when another
/// writer changed something this window had not seen — and that is the case the
/// window most needs to learn about, so it can show the other window's edit
/// rather than go on displaying a value the file no longer holds. The selection
/// applied below is the written one for the same reason. What the reply still
/// does not carry is an unknown section the merge preserved: `DesktopSettings`
/// has nowhere to put one.
///
/// # A save that half-happened says so (issue #1350's review)
///
/// The deck edits go to the shared `remotes.toml` and the rest to
/// `desktop.toml`, and two files cannot be replaced atomically together. A save
/// that fails after the deck edits landed rejects with
/// [`crate::dto::DesktopSettingsSaveError::Partial`]: a message naming which
/// half was saved, plus the settings re-read from disk, whose deck list is also
/// put into force here. A save whose deck edits were aimed at a deck that
/// changed outside the app (a CLI remove and re-add under the same name) wrote
/// nothing, and rejects the same way — the window's list is stale, so it is
/// replaced with the one on disk. Every other failure rejects with a plain
/// string, as before.
///
/// # The accepted strings are length-bounded
///
/// A compromised webview could otherwise send an arbitrarily long appearance
/// token that gets allocated and lowercased on the way in. The bound is
/// [`settings::MAX_APPEARANCE_TOKEN_BYTES`], checked inside `AppearanceMode`'s
/// deserializer *before* the normalising copy, so it covers this command and a
/// hand-edited document with one check; an over-length value fails argument
/// deserialisation with a message naming the limit and carrying no path.
///
/// A full strict DTO with `deny_unknown_fields` is deliberately **not** here.
/// It adds no new privilege class — a compromised main webview already holds
/// strictly stronger command and terminal surfaces than this one — while the
/// length bound is the part that removes the unbounded-allocation shape. What
/// remains outside our reach is the size of the IPC message itself, which the
/// framework parses before this signature is reached.
#[tauri::command]
async fn desktop_set_settings(
    app: AppHandle,
    webview: Webview,
    state: State<'_, DesktopState>,
    voice_state: State<'_, VoiceState>,
    settings: DesktopSettings,
    base: Option<DesktopSettings>,
) -> Result<crate::dto::RevisedSettings, crate::dto::DesktopSettingsSaveError> {
    ensure_main_webview(&webview)?;
    // Held from the write until its voice settings are in force, so the saves
    // put them in force in the order they were written and an older save
    // finishing late cannot act on settings a newer one replaced.
    let order = voice_state.saves.lock().await;
    // On a blocking worker: the save is synchronous filesystem work — a read,
    // an `fsync`, a rename — and since #828 it can also wait up to
    // `SAVE_LOCK_WAIT` for another window's save to let go of the lock. None of
    // that belongs on an async worker other commands are scheduled on.
    let saved = tauri::async_runtime::spawn_blocking(move || {
        crate::settings::save(base.as_ref(), &settings)
    })
    .await
    .map_err(|error| {
        eprintln!("desktop settings: the save task did not complete: {error}");
        "Saving the desktop settings did not complete. Try again.".to_string()
    })?;
    let failure = match saved {
        Ok(written) => {
            // Issue #2663: stamped while `order` is held, after the write.
            let written = crate::dto::RevisedSettings::stamp(written);
            // Issue #1620: published while `order` is still held, so the
            // newest deck list `apply_selection` can find is the newest write.
            state.saved_selections.publish(&written.settings);
            voice_state
                .put_saved_in_force(
                    order,
                    &written.settings,
                    |consented| {
                        if consented {
                            emit_reading_consent_on(&app)
                        } else {
                            emit_reading_consent_off(&app)
                        }
                    },
                    apply_selection(&app, &state),
                )
                .await;
            return Ok(written);
        }
        Err(failure) => failure,
    };
    // The detail names the path and belongs in the app's own log; the webview
    // gets the sanitized half, the way connection errors already do.
    eprintln!("{}", failure.detail());
    let message = safe_message(failure.public());
    if !failure.decks_saved() && !failure.deck_list_conflict() {
        return Err(message.into());
    }
    // Issue #1350's review: the deck edits reached `remotes.toml` and
    // `desktop.toml` did not — or the deck list changed outside the app so the
    // edits could not be applied — so neither the edit nor the window's copy
    // is what is on disk. Re-read both, put that deck list into force — so a
    // removed deck's tunnel closes and an added one is watched — and hand it to
    // the window with the error, so it shows what is actually there.
    let Some(disk) = load_disk_settings().await else {
        return Err(message.into());
    };
    let disk = crate::dto::RevisedSettings::stamp(disk);
    put_settings_in_force(&app, &state, &voice_state, order, &disk.settings).await;
    Err(crate::dto::DesktopSettingsSaveError::Partial(Box::new(
        crate::dto::DesktopPartialSettingsSave {
            message,
            written: disk,
        },
    )))
}

/// The settings as they are on disk, the deck list included, read on a
/// blocking worker; `None` when the task did not complete.
async fn load_disk_settings() -> Option<DesktopSettings> {
    tauri::async_runtime::spawn_blocking(|| crate::settings::load_snapshot().settings)
        .await
        .ok()
}

/// Put `settings`, read from disk, into force as a settings save's are: publish
/// its deck list while `order` (the saves' order) is still held, then its voice
/// settings, then the deck work (watchers for decks that arrived, the
/// selection retargeted). The partial-save path and the deck-list watch
/// (issue #2663, [`deck_list_watch`]) share it, so a deck list changed outside
/// the app goes into force exactly as one the app wrote.
async fn put_settings_in_force(
    app: &AppHandle,
    state: &DesktopState,
    voice_state: &VoiceState,
    order: tokio::sync::MutexGuard<'_, ()>,
    settings: &DesktopSettings,
) {
    state.saved_selections.publish(settings);
    voice_state
        .put_saved_in_force(
            order,
            settings,
            |consented| {
                if consented {
                    emit_reading_consent_on(app)
                } else {
                    emit_reading_consent_off(app)
                }
            },
            apply_selection(app, state),
        )
        .await;
}

/// Rename a remote deck (issue #1426) and return the settings as they are now
/// on disk — the same shape [`desktop_set_settings`] answers with.
///
/// `deck` is the row as the window shows it — the settings document's own row,
/// so it arrives through the same validating types a save does; `name` is the
/// new name. The shared library does the rename ([`crate::decks::rename`]): it
/// validates the name, refuses one another deck has, and keeps the deck's id,
/// so the selection and everything keyed on the deck still name it. The row
/// is found by `deck`'s id and renamed only while it still has `deck`'s
/// address and name: an id derived from a name can pass to another deck, and
/// the window must not rename a deck it never showed.
///
/// A refusal rejects with the sentence the rename form shows as it is — the
/// library's own wording, the same one [`desktop_check_deck_name`] gives. When
/// the row is no longer the deck the window showed, or is no longer in the
/// deck list at all ([`crate::decks::refusal_shows_disk`]), the rejection also carries
/// the settings re-read from disk (a [`crate::dto::DesktopSettingsSaveError::Partial`],
/// as a save's conflict does), so the window shows the list as it is. A
/// failure to read or write the deck list rejects with a sentence that names
/// no path; the path goes to the app's log.
///
/// The applied selection is re-read afterwards so the fleet view's deck names
/// ([`crate::dto::ObservedDeckDto::name`]) show the new name, and a snapshot
/// is emitted to carry it.
#[tauri::command]
async fn desktop_rename_deck(
    app: AppHandle,
    webview: Webview,
    state: State<'_, DesktopState>,
    voice_state: State<'_, VoiceState>,
    deck: crate::settings::RemoteEndpointSettings,
    name: String,
) -> Result<crate::dto::RevisedSettings, crate::dto::DesktopSettingsSaveError> {
    use dot_agent_deck::deck_list::RenameDeckError;
    ensure_main_webview(&webview)?;
    // Bounded before it is handed on: nothing longer can be a valid name.
    if name.len() > dot_agent_deck::deck_list::MAX_DECK_NAME_BYTES {
        return Err(RenameDeckError::InvalidName(
            dot_agent_deck::deck_list::DeckNameError::TooLong { len: name.len() },
        )
        .to_string()
        .into());
    }
    // Issue #1620: a rename writes the deck list too, so it takes the order
    // settings saves write in, and publishes what it read back before letting
    // go — otherwise a save that wrote before it could publish after it, and
    // put the deck names from before the rename back into force.
    let order = voice_state.saves.lock().await;
    let renamed = tauri::async_runtime::spawn_blocking(move || {
        crate::decks::rename(&crate::decks::remotes_path(), &deck, &name)?;
        Ok::<_, RenameDeckError>(crate::settings::load_snapshot().settings)
    })
    .await
    .map_err(|error| {
        eprintln!("desktop decks: the rename task did not complete: {error}");
        "Renaming the deck did not complete. Try again.".to_string()
    })?;
    let written = match renamed {
        Ok(written) => written,
        Err(error) if crate::decks::refusal_shows_disk(&error) => {
            let message = error.to_string();
            let Ok(disk) =
                tauri::async_runtime::spawn_blocking(|| crate::settings::load_snapshot().settings)
                    .await
            else {
                return Err(message.into());
            };
            let disk = crate::dto::RevisedSettings::stamp(disk);
            state.saved_selections.publish(&disk.settings);
            drop(order);
            apply_selection(&app, &state).await;
            return Err(crate::dto::DesktopSettingsSaveError::Partial(Box::new(
                crate::dto::DesktopPartialSettingsSave {
                    message,
                    written: disk,
                },
            )));
        }
        Err(error) => return Err(rename_error_message(error).into()),
    };
    let written = crate::dto::RevisedSettings::stamp(written);
    state.saved_selections.publish(&written.settings);
    drop(order);
    apply_selection(&app, &state).await;
    refresh_and_emit(&app, &state.daemon).await;
    Ok(written)
}

/// What the webview is told about a refused or failed rename: the library's
/// sentence for a refusal, and a path-free one for a registry failure.
fn rename_error_message(error: dot_agent_deck::deck_list::RenameDeckError) -> String {
    use dot_agent_deck::deck_list::RenameDeckError;
    match error {
        RenameDeckError::Config(error) => {
            let error = crate::settings::deck_list_error(error);
            eprintln!("{}", error.detail());
            safe_message(error.public())
        }
        refused => refused.to_string(),
    }
}

/// The name a deck at `host` (and `user`) gets when it is added without one —
/// what the add form pre-fills (issue #1426). The shared library derives it
/// against the deck list as it is now, exactly as a save that carries no name
/// would.
///
/// Rejects with the host's (or user's) own validation sentence when either is
/// not a valid value, and with a path-free sentence when the deck list cannot
/// be read.
#[tauri::command]
async fn desktop_default_deck_name(
    webview: Webview,
    host: String,
    user: Option<String>,
) -> Result<String, String> {
    use dot_agent_deck::remote_tunnel::{Hostname, SshUser};
    ensure_main_webview(&webview)?;
    let host = Hostname::parse(&host).map_err(|error| error.to_string())?;
    let user = user
        .filter(|user| !user.is_empty())
        .map(|user| SshUser::parse(&user))
        .transpose()
        .map_err(|error| error.to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::decks::default_name(&crate::decks::remotes_path(), &host, user.as_ref())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(deck_list_read_error)
}

/// Whether `name` can be a deck's name — `null` when it can, otherwise the
/// sentence the save or the rename would refuse it with (issue #1426).
///
/// So the add and rename forms can check a name as it is typed without a copy
/// of the rule: the shared library stays the one authority on what a deck name
/// is. `id` is the deck being renamed (its own current name is no clash);
/// omit it for a deck being added.
#[tauri::command]
async fn desktop_check_deck_name(
    webview: Webview,
    name: String,
    id: Option<String>,
) -> Result<Option<String>, String> {
    ensure_main_webview(&webview)?;
    let id = id
        .map(|id| crate::settings::EndpointId::parse(&id))
        .transpose()
        .map_err(|error| error.to_string())?;
    if name.len() > dot_agent_deck::deck_list::MAX_DECK_NAME_BYTES {
        return Ok(Some(
            dot_agent_deck::deck_list::RenameDeckError::InvalidName(
                dot_agent_deck::deck_list::DeckNameError::TooLong { len: name.len() },
            )
            .to_string(),
        ));
    }
    tauri::async_runtime::spawn_blocking(move || {
        crate::decks::check_name(&crate::decks::remotes_path(), &name, id.as_ref())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(deck_list_read_error)
}

/// A deck-list read failure as the webview sees it: no path, no file bytes.
fn deck_list_read_error(error: dot_agent_deck::remote::RemoteConfigError) -> String {
    let error = crate::settings::deck_list_error(error);
    eprintln!("{}", error.detail());
    safe_message(error.public())
}

/// The three credential commands (PRD #802 M4), and the one that is missing.
///
/// # There is no `desktop_load_secret`, deliberately
///
/// The webview may ask whether a credential is stored, replace one and forget
/// one. It may **not** read one back, and that omission is the point of the
/// seam rather than an oversight: PRD #803's rule is that a secret goes in
/// neither `desktop.toml` nor `localStorage`, and a command returning a
/// credential to the webview would put it one `JSON.stringify` away from the
/// second half of that. `secrets::SecretStore::load` exists for the Rust side,
/// where M5's and M7's backends make their network call — which is where the
/// CSP already forces every network hop to happen, so nothing needs the value
/// over there.
///
/// # Each one answers with the resulting status
///
/// So a panel needs no second round trip to know what it is now looking at, and
/// cannot render a stale answer between the two.
///
/// # A failure is an `Err`, never a status saying "nothing stored"
///
/// The outcome PRD #802 M4 says to design against is *a user who thinks their
/// key is stored and finds voice broken tomorrow.* A store that failed
/// therefore rejects rather than resolving: the webview's `catch` is what shows
/// the sentence. `secrets::SecretStatus::problem` covers the other direction —
/// a *read* that could not find out, which is not the same as "nothing is
/// stored" and must not render as it.
///
/// # Blocking
///
/// A keychain call is a D-Bus round trip on Linux and can prompt on every
/// platform, so each one goes through `spawn_blocking` rather than sitting on
/// the async runtime the other commands share.
#[tauri::command]
async fn desktop_secret_status(webview: Webview, id: String) -> Result<SecretStatus, String> {
    ensure_main_webview(&webview)?;
    let id = parse_secret_id(&id)?;
    on_keychain(move |store| store.status(id)).await
}

#[tauri::command]
async fn desktop_store_secret(
    webview: Webview,
    id: String,
    secret: String,
) -> Result<SecretStatus, String> {
    ensure_main_webview(&webview)?;
    let id = parse_secret_id(&id)?;
    // The `Secret` is built here and moved into the closure, so the credential
    // exists as a plain `String` for exactly as long as it takes serde to hand
    // it over.
    let secret = Secret::new(secret);
    on_keychain(move |store| {
        store.store(id, &secret)?;
        Ok::<_, SecretError>(store.status(id))
    })
    .await?
    .map_err(report_secret_error)
}

#[tauri::command]
async fn desktop_forget_secret(webview: Webview, id: String) -> Result<SecretStatus, String> {
    ensure_main_webview(&webview)?;
    let id = parse_secret_id(&id)?;
    on_keychain(move |store| {
        store.delete(id)?;
        Ok::<_, SecretError>(store.status(id))
    })
    .await?
    .map_err(report_secret_error)
}

/// The webview names a credential by its token, and an unknown one is refused.
///
/// A closed set rather than a free string for `secrets::SecretId`'s reason: a
/// caller that could pass any name could strand a key under one nothing later
/// reads.
fn parse_secret_id(raw: &str) -> Result<SecretId, String> {
    SecretId::parse(raw).ok_or_else(|| {
        format!(
            "unknown credential id; the ids are {}",
            SecretId::ALL
                .iter()
                .map(|id| id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

/// Run one blocking keychain operation off the async runtime.
///
/// The `Err` is the join failure — a panic inside the closure — and is separate
/// from whatever the operation itself returned, which is why the two commands
/// above have two `?`s.
async fn on_keychain<T: Send + 'static>(
    work: impl FnOnce(&KeychainSecretStore) -> T + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || work(&KeychainSecretStore::new()))
        .await
        .map_err(|error| safe_message(format!("the credential store call failed: {error}")))
}

/// A failed credential operation, split the way a failed settings save is: the
/// detail names whatever the platform said and belongs in the app's log, the
/// webview gets the sentence.
fn report_secret_error(error: SecretError) -> String {
    eprintln!("{}", error.detail());
    safe_message(error.public())
}

/// PRD #802 M7: the microphone, and the four commands the panel drives it with.
///
/// # What M6 calls, and in what order
///
/// `desktop_voice_status` to decide whether to offer a microphone at all;
/// `desktop_voice_start` on the first press; `desktop_voice_stop` on the
/// second, which closes the device, transcribes and answers with the
/// transcript; `desktop_voice_cancel` when the panel closes or the user escapes.
/// Between a start and a stop, `desktop_voice_status` is how the surface learns
/// that the length cap ended the recording on its own — from the user's side the
/// microphone simply stopped, and a panel that did not know why would go on
/// rendering *listening…* over a closed device.
///
/// # Stop transcribes; it does not hand back a buffer
///
/// The alternative shape — a third command that takes the audio and returns
/// text — would put a `Pcm16` on the IPC boundary, which is a base64 copy of up
/// to 960 KB of the user's voice crossing into the webview for no reason. PRD
/// #802's Open Question 5 says no part of an utterance is persisted; keeping
/// the audio inside this process is the same rule applied one seam earlier. The
/// webview receives a transcript, which it has to render anyway, and nothing
/// else.
///
/// # There is no `desktop_voice_transcribe` taking a credential either
///
/// The key is read Rust-side from the keychain at call time, exactly as PRD
/// #802 M4 and M5 established. `desktop_secret_status`, `…_store` and
/// `…_forget` remain the whole credential surface, and `load` is still
/// deliberately absent.
pub(crate) struct VoiceState {
    /// One session per process: one microphone, one utterance at a time — and,
    /// since PRD #802's sleep work, the machine held awake beside it.
    ///
    /// A [`voice::VoiceHold`] rather than the session on its own, and the
    /// grouping is load-bearing rather than tidiness: it owns both resources
    /// voice holds on the user's machine and is the only thing that can end
    /// either. Its module docs carry the property and how the compiler holds
    /// it.
    ///
    /// Cheap to clone — both halves are `Arc`s — which is what the cap timer
    /// (a spawned task outliving the command that started it) and every
    /// `spawn_blocking` below need.
    hold: voice::VoiceHold,
    /// PRD #1497 — reading's sessions, one per agent being read.
    reading: ReadingSessions,
    /// PRD #1497 — the saved settings, published to the provider speech
    /// requests in flight so a save that no longer permits one cancels it.
    speech: voice::speech::SpeechRevocation,
    /// PRD #1497 — orders settings saves until their voice settings are in
    /// force ([`Self::put_saved_in_force`]). Since issue #1620 it is also the
    /// order their deck lists are published in, which a deck rename takes too
    /// (`DesktopState::saved_selections`).
    saves: tokio::sync::Mutex<()>,
}

impl VoiceState {
    /// A save wrote `settings`: reading ends unless it is still consented to,
    /// and every provider speech request they do not permit is cancelled — at
    /// once, before `deck_work` (retargeting the selection, which can wait on
    /// a daemon) is awaited, since the settings are already on disk (PR
    /// #1617's third review). `order` is released then, so the next save puts
    /// its own settings in force after these and need not wait on the deck
    /// work.
    ///
    /// Every save then calls `consent` with whether reading is consented to,
    /// which tells every webview of this app (PR #1617's fourth review): with
    /// it off, a webview whose start is in progress has nothing here to end,
    /// and a window other than the one that saved never sees the new settings
    /// otherwise; with it on, a start that read the settings before this save
    /// reached the disk was refused, and is tried again.
    async fn put_saved_in_force(
        &self,
        order: tokio::sync::MutexGuard<'_, ()>,
        settings: &DesktopSettings,
        consent: impl FnOnce(bool),
        deck_work: impl std::future::Future<Output = ()>,
    ) {
        consent(self.reading.end_unless_consented(settings));
        self.speech
            .publish(&settings.voice.clone().unwrap_or_default());
        drop(order);
        deck_work.await;
    }
}

impl Default for VoiceState {
    fn default() -> Self {
        Self {
            // Constructs no host and opens no device — `cpal` is not touched
            // until a `start`. An app on a machine with no audio server starts
            // normally and finds out at the first press, which is where the
            // sentence for it already is. The sleep inhibit is the same: the
            // platform is not asked for anything until voice is switched on.
            hold: voice::VoiceHold::new(Arc::new(voice::CpalSource::new())),
            reading: ReadingSessions::default(),
            speech: voice::speech::SpeechRevocation::default(),
            saves: tokio::sync::Mutex::new(()),
        }
    }
}

/// What the webview is told about the microphone.
///
/// [`voice::CaptureStatus`]'s four fields, flattened, plus the two that come
/// from the settings document rather than from the session — which is why this
/// lives here and not in `voice::capture`, a module that deliberately reads no
/// settings.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStatus {
    #[serde(flatten)]
    pub capture: voice::CaptureStatus,
    /// Whether a microphone path is offered at all.
    ///
    /// **Always true from this process since `Speech = off` went**, and that is
    /// worth stating rather than leaving to be rediscovered: every speech
    /// backend this build ships can run, so no settings document can turn the
    /// stage off. What used to be reported here — *nothing is set up* — is now
    /// reported where it actually happens, as
    /// [`voice::TranscriptionOutcome::NotConfigured`] naming the container to
    /// start or the key to paste.
    ///
    /// The field stays because the SURFACE still has the question and two other
    /// answerers: a runtime with no capture verbs at all, and the browser
    /// fixture, which has no Rust side and therefore nothing to transcribe
    /// with. Both report `false` and both render `VOICE_UNAVAILABLE`.
    pub available: bool,
    /// Which transcriber would answer — `local` or `remote`.
    pub backend: &'static str,
}

/// The transcription backend the settings document currently names.
///
/// Read per call rather than cached, for `voice::resolver_for`'s reason: a user
/// who changes the setting uses it on the next utterance instead of after a
/// restart. **That is what makes pressing Voice again after choosing a backend
/// work without a restart**, which PRD #802 M6's rewrite turned from a nicety
/// into the documented behaviour of the unavailable path.
///
/// **The cost is no longer "one small TOML read per button press".** It was,
/// while the only status reads were one per press plus one a second inside an
/// open dialog. Continuous voice control polls `desktop_voice_status` every
/// `VOICE_STATUS_POLL_MS` — 250 ms — for as long as the microphone is open, so
/// this is **four small TOML reads a second** in that state and one per call
/// everywhere else. At a few tens of microseconds each that is not worth
/// caching away the freshness above.
///
/// It reads `desktop.toml` alone, through `load_settings_without_decks`, so the
/// poll never touches the shared `remotes.toml` a full `load_snapshot` also
/// parses (issue #1350's review).
///
/// One consequence is worth naming rather than discovering: the load
/// logs a malformed document through `log_document_problem`, which is a bare
/// `eprintln!` with no rate limit. A `desktop.toml` this build cannot parse
/// therefore writes four stderr lines a second while voice is on, where it
/// wrote one. It is a misconfiguration either way, and the fix — if it ever
/// matters — is a log-once latch in `settings.rs` rather than a cache here.
fn voice_speech_settings() -> crate::settings::TranscriptionSettings {
    crate::settings::load_settings_without_decks()
        .voice
        .unwrap_or_default()
        .transcription
}

fn voice_status(hold: &voice::VoiceHold) -> VoiceStatus {
    VoiceStatus {
        capture: hold.status(),
        // See the field's doc comment: no settings document can turn the stage
        // off any more, and the not-set-up case is reported at the moment it
        // bites rather than as a permanent state of the app.
        available: true,
        backend: voice_speech_settings().backend.as_token(),
    }
}

/// A refused or failed capture, split the way a failed credential operation is:
/// the detail belongs in the app's own log and the webview gets the sentence.
///
/// Nothing here prints a transcript or a sample — a capture error names the
/// device or the state machine and never what was said, which is the rule PRD
/// #802's Open Question 5 sets and this is the one place it could be broken by
/// accident.
fn report_capture_error(error: voice::CaptureError) -> String {
    safe_message(error.detail())
}

/// Open the microphone. Idle, done or failed → recording.
#[tauri::command]
async fn desktop_voice_start(
    webview: Webview,
    voice_state: State<'_, VoiceState>,
) -> Result<VoiceStatus, String> {
    ensure_main_webview(&webview)?;
    let hold = voice_state.hold.clone();

    // Opening an audio device is a round trip to the OS and can prompt, so it
    // goes through `spawn_blocking` rather than sitting on the async runtime
    // every other command shares — the same treatment a keychain call gets.
    //
    // PRD #802's sleep work rides in the same closure for the same reason:
    // [`voice::VoiceHold::start`] asks the platform to keep the machine awake
    // after the device opens, which on Linux is a D-Bus round trip. Both are
    // blocking calls to the operating system, so both belong off the runtime.
    let started = {
        let hold = hold.clone();
        tauri::async_runtime::spawn_blocking(move || hold.start())
            .await
            .map_err(|error| safe_message(format!("the microphone call failed: {error}")))?
    };
    let (_, ticket) = started.map_err(report_capture_error)?;

    // The other half of the length cap. `voice::PcmSink` already refuses to
    // grow past `MAX_UTTERANCE`, which bounds the allocation; this is what
    // releases the DEVICE, so a forgotten toggle does not leave a microphone
    // open for the life of the app. The ticket is what stops a timer outliving
    // its own utterance and closing the next one.
    tauri::async_runtime::spawn(async move {
        // Not always the whole cap: a microphone kept open since the last
        // utterance has been recording this one since then (PR #1451).
        tokio::time::sleep(ticket.remaining()).await;
        // Blocking for the reason the open above is: releasing the device
        // joins its thread, which is as slow as the platform's teardown.
        let _ = tauri::async_runtime::spawn_blocking(move || hold.cap_reached(ticket)).await;
    });

    Ok(voice_status(&voice_state.hold))
}

/// Close the microphone and transcribe what it heard. Recording →
/// transcribing → done or failed. `on_split` gets one message once the
/// recording is split, before transcription ([`stop_and_transcribe`]).
#[tauri::command]
async fn desktop_voice_stop(
    webview: Webview,
    voice_state: State<'_, VoiceState>,
    on_split: Channel<()>,
) -> Result<voice::VoiceTranscription, String> {
    ensure_main_webview(&webview)?;
    stop_and_transcribe(
        &voice_state.hold,
        // A webview that has gone away cannot be told; the stop goes on, and
        // a webview that missed the message closes its segment when this
        // command answers instead.
        move || {
            let _ = on_split.send(());
        },
        || {
            voice::transcriber_for(
                &voice_speech_settings(),
                Arc::new(KeychainSecretStore::new()),
            )
        },
    )
    .await
}

/// [`desktop_voice_stop`]'s work: close the microphone, call `split`, then
/// transcribe with the backend `transcriber` builds.
///
/// `split` runs once the recording has been split — this utterance's audio
/// taken, the kept device (PR #1451) recording the next one — and before
/// transcription starts (PRD #1631). The webview
/// counts the app's own speech against this utterance only until then: speech
/// that starts after the split is not in this audio, however long the
/// transcription takes. A stop the device refuses never calls it.
async fn stop_and_transcribe(
    hold: &voice::VoiceHold,
    split: impl FnOnce(),
    transcriber: impl FnOnce() -> Box<dyn voice::Transcriber>,
) -> Result<voice::VoiceTranscription, String> {
    // Blocking, like the open in `desktop_voice_start`: a device the length
    // cap closed is let go here, which joins its thread, and a driver that is
    // slow to let go would otherwise park a runtime worker for as long as it
    // takes.
    let stopping = hold.clone();
    let audio = tauri::async_runtime::spawn_blocking(move || stopping.stop())
        .await
        .map_err(|error| safe_message(format!("the microphone call failed: {error}")))?
        .map_err(report_capture_error)?;
    split();
    let transcriber = transcriber();
    let result = voice::handle_audio(transcriber.as_ref(), &audio).await;
    hold.settle(result.outcome.is_heard());
    Ok(result)
}

/// What the microphone is doing right now, and whether one is offered at all.
#[tauri::command]
async fn desktop_voice_status(
    webview: Webview,
    voice_state: State<'_, VoiceState>,
) -> Result<VoiceStatus, String> {
    ensure_main_webview(&webview)?;
    Ok(voice_status(&voice_state.hold))
}

/// Abandon the recording without transcribing it — a closed panel, an escape
/// key, a user who changed their mind.
///
/// Idempotent and never refused, because each of those can arrive in any state
/// and a caller that has to know which one it is in would get it wrong.
#[tauri::command]
async fn desktop_voice_cancel(
    webview: Webview,
    voice_state: State<'_, VoiceState>,
) -> Result<VoiceStatus, String> {
    ensure_main_webview(&webview)?;
    // Blocking for `desktop_voice_stop`'s reason — a cancel releases the same
    // device, and a closing panel is exactly when several of these arrive at
    // once.
    //
    // `release` rather than a bare cancel, and it is the ONLY spelling
    // available: `VoiceHold` keeps the session private precisely so this call
    // cannot close the microphone without also letting the machine sleep. This
    // is the press that turns voice off, so it is the one that must.
    let hold = voice_state.hold.clone();
    tauri::async_runtime::spawn_blocking(move || hold.release())
        .await
        .map_err(|error| safe_message(format!("the microphone call failed: {error}")))?;
    Ok(voice_status(&voice_state.hold))
}

/// Issue #2740 — a fresh capture boundary: start the next utterance on the
/// open device, dropping what it holds so far, only when not one frame of it
/// has risen out of the room. Answers whether it did. The voice panel asks
/// when a dialog a spoken answer is bound to changes because of the panel's
/// own operation, so the next words are recorded against the dialog on screen
/// and words already said are never moved to it.
#[tauri::command]
async fn desktop_voice_boundary(
    webview: Webview,
    voice_state: State<'_, VoiceState>,
) -> Result<bool, String> {
    ensure_main_webview(&webview)?;
    // Blocking for `desktop_voice_stop`'s reason: it takes the session lock and
    // the sink's, which the device thread holds while it fills the buffer.
    let hold = voice_state.hold.clone();
    tauri::async_runtime::spawn_blocking(move || hold.boundary())
        .await
        .map_err(|error| safe_message(format!("the microphone call failed: {error}")))
}

/// The longest utterance this build will resolve, in bytes.
///
/// The panel's own transcripts are bounded — `voice::MAX_UTTERANCE` caps the
/// audio at 30 seconds — but that cap bounds the *audio*, not what arrives at
/// the IPC boundary, and this command trusts that boundary no more than
/// [`validate_agent_id`] does: an utterance becomes part of a model prompt. It
/// was also an argument to a child process while the agent-CLI intent backend
/// existed, and the bound outlived that backend because the first reason is
/// enough on its own. 2 KiB is far past any spoken command — thirty seconds of
/// speech is around 700 characters — while making a payload-shaped value
/// impossible.
const MAX_UTTERANCE_BYTES: usize = 2 * 1024;

/// The bounds on what the webview may declare its directory browser to be
/// showing (PRD #1223), checked by [`validate_voice_directories`] before any of
/// it reaches a model prompt or a resolver.
///
/// The entry count is the deck's own listing cap (`MAX_DIRECTORY_ENTRIES` in the
/// root crate's `directory_listing`, 1,000): a real declaration is a filtered
/// subset of one listing, so it can never exceed that. Written out rather than
/// imported, because this crate reaches into no root module about the deck's
/// filesystem (linkage-check rule 12, PRD #819); a deck that raised its cap would
/// make a full listing refused here, which fails loudly rather than silently.
/// The byte bounds are wide of any real filesystem — a component is 255 bytes on
/// every filesystem this app ships to, a path at most `PATH_MAX` — and narrow of
/// a payload.
const MAX_VOICE_DIRECTORY_ENTRIES: usize = 1_000;
const MAX_VOICE_DIRECTORY_NAME_BYTES: usize = 1024;
const MAX_VOICE_DIRECTORY_PATH_BYTES: usize = 4096;
const MAX_VOICE_DECK_ID_BYTES: usize = 256;

/// Refuse a directory declaration no real browser could have produced.
///
/// A refusal is an `Err` for the whole command rather than a declaration
/// quietly dropped: dropping it would make the directory rows `callable: false`
/// and render a hint telling the user to open a dialog that IS open, which is a
/// wrong sentence rather than an honest failure. Only a misbehaving page can
/// reach it.
fn validate_voice_directories(directories: &voice::VoiceDirectories) -> Result<(), String> {
    let too_long = |value: &str, limit: usize| value.len() > limit;
    // A paged listing's other pages are children of the same directory, so
    // the pages together are bounded as one listing is (PR #1451 round 3,
    // change 4).
    let elsewhere = directories
        .paging
        .as_ref()
        .map_or(&[][..], |paging| paging.elsewhere.as_slice());
    if directories.entries.len() + elsewhere.len() > MAX_VOICE_DIRECTORY_ENTRIES
        || !voice_paging_is_sound(directories.paging.as_ref(), MAX_VOICE_DIRECTORY_NAME_BYTES)
        || too_long(&directories.deck_id, MAX_VOICE_DECK_ID_BYTES)
        || too_long(&directories.path, MAX_VOICE_DIRECTORY_PATH_BYTES)
        || directories.entries.iter().any(|entry| {
            too_long(&entry.name, MAX_VOICE_DIRECTORY_NAME_BYTES)
                || too_long(&entry.path, MAX_VOICE_DIRECTORY_PATH_BYTES)
        })
    {
        return Err(
            "the directory listing sent with that command is larger than any daemon lists"
                .to_string(),
        );
    }
    Ok(())
}

/// Whether a declared [`voice::VoicePaging`] is one a real paged list could
/// have produced: pages counted from 1 and every name within `name_limit`.
/// Absent paging is sound. How many items it may carry is the caller's bound.
fn voice_paging_is_sound(paging: Option<&voice::VoicePaging>, name_limit: usize) -> bool {
    paging.is_none_or(|paging| {
        paging.page >= 1
            && paging
                .elsewhere
                .iter()
                .all(|item| item.page >= 1 && item.name.len() <= name_limit)
    })
}

/// The bounds on the New agent form a webview may declare (PRD #1223), checked
/// by [`validate_voice_new_agent`] for [`validate_voice_directories`]' reason.
///
/// Both lists are small closed sets on a real form: the Mode row is `No mode`,
/// one chip per orchestration a project defines, and three authoring kinds; the
/// agent list is a deck's registry. The caps are far above either
/// and far below a payload.
const MAX_VOICE_FORM_CHOICES: usize = 256;
const MAX_VOICE_FORM_CHOICE_BYTES: usize = 1024;

/// Refuse a New agent declaration no real dialog could have produced.
fn validate_voice_new_agent(new_agent: &voice::VoiceNewAgent) -> Result<(), String> {
    let Some(form) = &new_agent.form else {
        return Ok(());
    };
    let too_long = |value: &str, limit: usize| value.len() > limit;
    let oversized = |choices: &[voice::VoiceChoice]| {
        choices.len() > MAX_VOICE_FORM_CHOICES
            || choices.iter().any(|choice| {
                too_long(&choice.id, MAX_VOICE_FORM_CHOICE_BYTES)
                    || too_long(&choice.label, MAX_VOICE_FORM_CHOICE_BYTES)
            })
    };
    if too_long(&form.deck_id, MAX_VOICE_DECK_ID_BYTES)
        || too_long(&form.path, MAX_VOICE_DIRECTORY_PATH_BYTES)
        || oversized(&form.modes)
        || oversized(&form.agent_types)
        || oversized(&form.withheld_modes)
        || form
            .mode_paging
            .as_ref()
            .is_some_and(|paging| paging.elsewhere.len() > MAX_VOICE_FORM_CHOICES)
        || !voice_paging_is_sound(form.mode_paging.as_ref(), MAX_VOICE_FORM_CHOICE_BYTES)
    {
        return Err(
            "the New agent form sent with that command is larger than any form shows".to_string(),
        );
    }
    Ok(())
}

/// PRD #1260 — the dictation target a webview may declare: two ids, each
/// bounded like the deck id a form declares, and neither empty, since a mode
/// aimed at nobody is not a mode.
fn validate_voice_dictation(dictation: &voice::VoiceDictationTarget) -> Result<(), String> {
    let bad = |value: &str| value.is_empty() || value.len() > MAX_VOICE_DECK_ID_BYTES;
    if bad(&dictation.deck_id) || bad(&dictation.agent_id) {
        return Err(
            "the typing target sent with that command names no agent a pane shows".to_string(),
        );
    }
    Ok(())
}

/// The bounds on the deck step a webview may declare (PRD #1223), checked by
/// [`validate_voice_deck_step`] for [`validate_voice_directories`]' reason.
///
/// A deck step lists the observed fleet, a handful of decks; the reason is
/// display text the webview has already cut to `DISPLAY_LIMITS.message` (240
/// characters, so at most 960 bytes).
const MAX_VOICE_DECK_STEP_ROWS: usize = 256;
const MAX_VOICE_DECK_REASON_BYTES: usize = 1024;

/// Refuse a deck step no real dialog could have produced.
fn validate_voice_deck_step(deck_step: &[voice::VoiceDeckChoice]) -> Result<(), String> {
    if deck_step.len() > MAX_VOICE_DECK_STEP_ROWS
        || deck_step.iter().any(|choice| {
            choice.deck_id.len() > MAX_VOICE_DECK_ID_BYTES
                || choice
                    .reason
                    .as_ref()
                    .is_some_and(|reason| reason.len() > MAX_VOICE_DECK_REASON_BYTES)
        })
    {
        return Err(
            "the daemon list sent with that command is larger than any fleet shows".to_string(),
        );
    }
    Ok(())
}

/// How many `[[endpoints.remote]]` rows of the Deck selector's section voice
/// adds to the decks a switch resolves against (PRD #1195). Past it
/// [`selector_voice_decks`] adds none of them, and a switch naming a deck only
/// the selector lists is refused with a sentence that says so
/// ([`voice::refuse_switch_beyond_selector`]).
///
/// It bounds what one utterance hands the intent backend, not what the
/// webview may send: every deck voice resolves against is a label in the
/// backend's state block (`voice::prompt::state`), so an unbounded section is
/// an unbounded prompt on every command. It does not bound the IPC payload —
/// Tauri has deserialized the whole section before this is read — and it is
/// not a boundary check: the section is still the app's own settings, and the
/// utterance resolves whatever its size (Qodo on PR #1340, where refusing an
/// oversized section refused every voice command, though neither the schema
/// nor the selector caps rows). It bounds the selector's contribution only:
/// the observed fleet ([`voice_decks`]) is taken whole, as it was before.
const MAX_VOICE_SELECTOR_ROWS: usize = 256;

/// The row count of a Deck selector section voice does not take decks from —
/// `None` when it is within [`MAX_VOICE_SELECTOR_ROWS`] or absent.
fn selector_rows_beyond_voice(
    endpoints: Option<&crate::settings::EndpointSettings>,
) -> Option<usize> {
    endpoints
        .map(|section| section.remote.len())
        .filter(|rows| *rows > MAX_VOICE_SELECTOR_ROWS)
}

/// PRD #802 M6: take one utterance to an outcome carrying the sentence to show.
///
/// # What it does NOT do
///
/// It runs nothing. A [`voice::VoiceOutcome::Dispatch`] names an entry in the
/// frontend action registry (`desktop/src/lib/voiceActions.ts`) and the webview
/// dispatches it where a click dispatches one — so this command's whole output
/// is a classified situation plus the sentence for it, and every refusal is one
/// of those situations rather than an `Err`. The `Err`s below are the two things
/// that are not situations: a call that came from somewhere it must not, and an
/// utterance the boundary refuses to carry.
///
/// # The screen is a parameter and the agents are not
///
/// An utterance is resolved against the live state the app already holds, and
/// each piece of that state is read where it already lives. The agent list is
/// read HERE, from the selected deck's own snapshot, because that is where it
/// lives and a list arriving from the webview would be a second answer to "what
/// agents are there" with nothing keeping the two in step. The mounted screen
/// cannot be read here at all — it is React state — so it is the one piece the
/// webview states, which is what `DeckBridge.declareVoiceScreen` is.
///
/// **`directories` is the second such piece** (PRD #1223): what the New agent
/// dialog's directory browser is showing, which is that component's state and
/// nobody else's — the daemon lists one level per request and keeps none of
/// them. It is declared in the same call, for the same reason, and bounded by
/// [`validate_voice_directories`]. It is an IPC argument between this app's own
/// webview and its own Rust half; nothing about it reaches the daemon.
///
/// **`new_agent` is the third** (PRD #1223): the New agent form's Mode chips
/// and agent entries as they are on screen, present while the dialog is
/// open. Same route, same reason, bounded by [`validate_voice_new_agent`], and
/// likewise never sent to the daemon.
///
/// **`deck_step` is the fourth**: the New agent dialog's deck step — every
/// deck it lists and why each one it disables cannot take a spawn — declared
/// on every utterance, because the row it matters to opens the dialog. It
/// only annotates the decks read here ([`voice_decks`]), bounded by
/// [`validate_voice_deck_step`], and never reaches the daemon either.
///
/// **`endpoints` is the fifth** (PRD #1195): the `[endpoints]` section the Deck
/// selector is rendering, which is `useDesktopSettings`' React state. That
/// state is applied the moment the user edits it and written to disk behind
/// it, so reading `desktop.toml` here instead would refuse "switch deck to"
/// a deck the selector already shows (Qodo on PR #1340) — and would keep
/// refusing it if that write failed, since the edit stays applied on screen.
/// It crosses as the settings schema's own [`crate::settings::EndpointSettings`],
/// so every row is held to the same field types a saved document is, and
/// [`MAX_VOICE_SELECTOR_ROWS`] bounds how many of its rows voice takes decks
/// from — a larger section still resolves every command, and only a switch to
/// a deck the selector alone lists is refused. It is trusted no further
/// than that: it only decides which decks a spoken name can resolve to and
/// which selector token each maps to, and the webview's
/// `chooseDeckSelection` re-checks the token and the row's address against
/// its current settings before writing any switch. Like the other four it is
/// an IPC argument between this app's own webview and its own Rust half, in
/// one binary, and never reaches the daemon.
///
/// **`dictation` is the sixth** (PRD #1260): the agent the voice panel is in
/// the dictation mode for, present only while the mode is on. Its presence
/// makes the utterance local — classified against the reserved phrases and
/// otherwise typed, with no Commands backend call
/// ([`voice::handle_utterance_with_dictation`]). Bounded like the deck id above
/// and trusted no further: the typing itself goes through the webview's own
/// `sendTerminalInput` to the pane on screen, never to whatever this names.
///
/// **`reading` is the seventh** (PRD #1497): whether reading mode is on and
/// whether the app's speech overlapped this utterance, two booleans with
/// nothing to bound. While the app was speaking only a way of silencing it is
/// answered, and everything else is dropped with no Commands backend call
/// ([`voice::handle_utterance_with_modes`]).
///
/// # One `ListAgents` per utterance
///
/// [`get_snapshot`] fetches rather than reading a cache, which is one daemon
/// round trip per voice command. That is deliberate and it is cheap next to what
/// follows it: the intent backend measured **0.62–1.03 s** for the call this
/// snapshot is gathered for — and 4.30–6.30 s while the agent-CLI backend was
/// the default, which is the number PRD #802's risk entry was written against.
/// Resolving "open the tester" against a list from a minute ago is how a spoken
/// name resolves to an agent that has since exited.
///
/// The SELECTED deck's agents, not the fleet's. Every other single-deck command
/// reads the same snapshot, `open_agent` dispatches a pane whose terminal is the
/// selected deck's, and a fleet-wide list would let a spoken name resolve to an
/// agent on a machine the user is not looking at.
#[tauri::command]
// Eight, for `desktop_terminal_attach`'s reason: Tauri deserialises each wire
// field by NAME, so each declaration piece has to be a parameter.
#[allow(clippy::too_many_arguments)]
async fn desktop_voice_resolve(
    webview: Webview,
    state: State<'_, DesktopState>,
    utterance: String,
    screen: voice::Screen,
    directories: Option<voice::VoiceDirectories>,
    new_agent: Option<voice::VoiceNewAgent>,
    deck_step: Option<Vec<voice::VoiceDeckChoice>>,
    endpoints: Option<crate::settings::EndpointSettings>,
    dictation: Option<voice::VoiceDictationTarget>,
    reading: Option<voice::VoiceReadingState>,
    dashboard: Option<voice::VoiceDashboard>,
) -> Result<voice::VoiceResult, String> {
    ensure_main_webview(&webview)?;
    if utterance.len() > MAX_UTTERANCE_BYTES {
        return Err(format!(
            "that command is too long to send — {MAX_UTTERANCE_BYTES} bytes at most"
        ));
    }
    if let Some(directories) = &directories {
        validate_voice_directories(directories)?;
    }
    if let Some(new_agent) = &new_agent {
        validate_voice_new_agent(new_agent)?;
    }
    if let Some(deck_step) = &deck_step {
        validate_voice_deck_step(deck_step)?;
    }
    if let Some(dictation) = &dictation {
        validate_voice_dictation(dictation)?;
    }
    // Read per call rather than cached, for `voice_speech_settings`'s reason: a
    // user who changes the backend, the endpoint or the model uses it on the
    // next utterance instead of after a restart.
    let settings = crate::settings::load_settings_without_decks()
        .voice
        .unwrap_or_default();
    let resolver = voice::resolver_for(&settings.intent, Arc::new(KeychainSecretStore::new()));
    let snapshot = get_snapshot(&state.daemon).await;
    let others = other_deck_agents(
        &state.shown_agents,
        &snapshot.observed,
        &snapshot.connection.deck_id,
    );
    resolve_declared_utterance(
        resolver.as_ref(),
        screen,
        &snapshot.agents,
        Some(snapshot.connection.deck_id.as_str()),
        &snapshot.observed,
        VoiceDeclaration {
            directories: directories.as_ref(),
            new_agent: new_agent.as_ref(),
            deck_step: deck_step.as_deref(),
            endpoints: endpoints.as_ref(),
            dictation: dictation.as_ref(),
            reading: reading.unwrap_or_default(),
            dashboard: dashboard.as_ref(),
            other_agents: &others,
        },
        voice::Transcript::new(utterance),
        settings.labels,
        // PRD #2557: the dashboard's Fleet view is an experimental surface, so
        // voice neither sends its rows to the Commands backend nor resolves to
        // it while hidden.
        dot_agent_deck::features::show_desktop_fleet_view(),
    )
    .await
}

/// The webview-declared pieces [`desktop_voice_resolve`] resolves an utterance
/// against, each already through its boundary check.
struct VoiceDeclaration<'a> {
    directories: Option<&'a voice::VoiceDirectories>,
    new_agent: Option<&'a voice::VoiceNewAgent>,
    deck_step: Option<&'a [voice::VoiceDeckChoice]>,
    endpoints: Option<&'a crate::settings::EndpointSettings>,
    dictation: Option<&'a voice::VoiceDictationTarget>,
    /// PRD #1497 — reading mode and the app's own speech, two booleans.
    reading: voice::VoiceReadingState,
    /// PR #2491 (2026-11-25) — the agent dashboard's view and Needs you only,
    /// while the dashboard is the screen.
    dashboard: Option<&'a voice::VoiceDashboard>,
    /// PRD #2374 (PR #2378 review) — under All daemons, each other observed
    /// deck's agents, by deck id ([`other_deck_agents`]), which voice reaches
    /// beside the selected deck's ([`voice::VoiceDeck::agents`]). Empty when
    /// one deck is on screen.
    other_agents: &'a [(String, Vec<voice::DesktopAgent>)],
}

/// [`desktop_voice_resolve`] once the live state is read: the decks voice
/// resolves against, the utterance's outcome, and a switch addressed to the
/// Deck selector's token. Separate so it runs without a webview or a daemon.
// Nine: each piece `desktop_voice_resolve` reads or is sent, as `handle_utterance_with_dictation` takes them.
#[allow(clippy::too_many_arguments)]
async fn resolve_declared_utterance(
    resolver: &dyn voice::IntentResolver,
    screen: voice::Screen,
    agents: &[voice::DesktopAgent],
    agents_deck: Option<&str>,
    observed: &[crate::dto::ObservedDeckDto],
    declared: VoiceDeclaration<'_>,
    transcript: voice::Transcript,
    labels: crate::settings::LabelSharing,
    show_fleet_view: bool,
) -> Result<voice::VoiceResult, String> {
    let mut decks = voice_decks(observed, declared.deck_step, agents_deck);
    with_other_agents(&mut decks, declared.other_agents);
    // PRD #1195 M3: the decks the Deck selector lists, as the webview sent
    // them — the section the selector is rendering, not `desktop.toml`, which
    // lags it by a queued write — rather than only the ones the app observes,
    // which under a single-deck selection is the one deck already shown.
    let selections = selector_voice_decks(declared.endpoints, &mut decks, declared.deck_step);
    let mut result = voice::handle_utterance_with_modes(
        resolver,
        voice::table_for(show_fleet_view),
        screen,
        agents,
        &decks,
        declared.directories,
        declared.new_agent,
        declared.dictation,
        declared.reading,
        declared.dashboard,
        transcript,
        labels,
    )
    .await;
    voice::address_deck_switch(&mut result.outcome, |deck_id| {
        selections.get(deck_id).cloned()
    });
    if let Some(listed) = selector_rows_beyond_voice(declared.endpoints) {
        voice::refuse_switch_beyond_selector(
            &mut result.outcome,
            &decks,
            listed,
            MAX_VOICE_SELECTOR_ROWS,
        );
    }
    Ok(result)
}

/// The most bytes one offered candidate's text may carry across the boundary
/// ([`validate_voice_choice`]): a label or a value is a name, an id or a path.
const MAX_VOICE_CHOICE_TEXT_BYTES: usize = 4 * 1024;

/// Refuse an offered list no real choice could have produced: more entries
/// than [`voice::choice::MAX_CHOICES`], or text longer than any name.
fn validate_voice_choice(offered: &[voice::ResolvedParam]) -> Result<(), String> {
    let too_long = |param: &voice::ResolvedParam| {
        [&param.name, &param.spoken, &param.value, &param.label]
            .into_iter()
            .chain(param.deck_id.as_ref())
            .any(|text| text.len() > MAX_VOICE_CHOICE_TEXT_BYTES)
    };
    if offered.is_empty()
        || offered.len() > voice::choice::MAX_CHOICES
        || offered.iter().any(too_long)
    {
        return Err("the choice sent with that answer is not one this app offers".to_string());
    }
    Ok(())
}

/// PRD #1261: answer a pending numbered choice, locally.
///
/// **No Commands backend call.** The utterance is answered by
/// [`voice::choice::answer`] against the list the panel offered and against
/// what the app observes NOW — the selected deck's agents, read here as
/// [`desktop_voice_resolve`] reads them, and the dialog's declarations, sent
/// with the answer for that command's reasons. No model is asked anything, so
/// no observed name can steer which entry is chosen.
///
/// `action` is the row the choice completes; it only decides how decks are
/// keyed, because a switch's candidates carry the Deck selector's token
/// ([`voice::address_deck_switch`]). The webview dispatches the chosen entry
/// itself, through the same staleness checks a resolved dispatch meets.
#[tauri::command]
// Nine: each declaration piece is a parameter, for `desktop_voice_resolve`'s reason.
#[allow(clippy::too_many_arguments)]
async fn desktop_voice_choice(
    webview: Webview,
    state: State<'_, DesktopState>,
    utterance: String,
    action: String,
    offered: Vec<voice::ResolvedParam>,
    directories: Option<voice::VoiceDirectories>,
    new_agent: Option<voice::VoiceNewAgent>,
    deck_step: Option<Vec<voice::VoiceDeckChoice>>,
    endpoints: Option<crate::settings::EndpointSettings>,
) -> Result<voice::ChoiceAnswer, String> {
    ensure_main_webview(&webview)?;
    if utterance.len() > MAX_UTTERANCE_BYTES {
        return Err(format!(
            "that answer is too long to send — {MAX_UTTERANCE_BYTES} bytes at most"
        ));
    }
    validate_voice_choice(&offered)?;
    if let Some(directories) = &directories {
        validate_voice_directories(directories)?;
    }
    if let Some(new_agent) = &new_agent {
        validate_voice_new_agent(new_agent)?;
    }
    if let Some(deck_step) = &deck_step {
        validate_voice_deck_step(deck_step)?;
    }
    let snapshot = get_snapshot(&state.daemon).await;
    let others = other_deck_agents(
        &state.shown_agents,
        &snapshot.observed,
        &snapshot.connection.deck_id,
    );
    Ok(answer_declared_choice(
        &utterance,
        &action,
        &offered,
        &snapshot.agents,
        Some(snapshot.connection.deck_id.as_str()),
        &snapshot.observed,
        VoiceDeclaration {
            directories: directories.as_ref(),
            new_agent: new_agent.as_ref(),
            deck_step: deck_step.as_deref(),
            endpoints: endpoints.as_ref(),
            dictation: None,
            reading: voice::VoiceReadingState::default(),
            dashboard: None,
            other_agents: &others,
        },
    ))
}

/// The most items a numbered list may declare ([`validate_voice_numbered`]):
/// the directory listing's own bound, which is the longest list voice numbers.
const MAX_VOICE_NUMBERED_ENTRIES: usize = MAX_VOICE_DIRECTORY_ENTRIES;

/// The most sections a numbered list may declare: one per kind of list
/// (round 4, D7).
const MAX_VOICE_NUMBERED_SECTIONS: usize = 4;

/// Refuse a numbered list no screen could show: more items than the longest
/// list voice numbers, more sections than kinds of list, or text longer than
/// any name.
fn validate_voice_numbered(heard: &voice::numbers::VoiceNumberedList) -> Result<(), String> {
    let too_long = |entry: &voice::numbers::VoiceNumberedEntry| {
        [&entry.value, &entry.label]
            .into_iter()
            .chain(entry.deck_id.as_ref())
            .chain(&entry.names)
            .any(|text| text.len() > MAX_VOICE_CHOICE_TEXT_BYTES)
            || entry.names.len() > MAX_VOICE_NUMBERED_NAMES
    };
    if heard.len() > MAX_VOICE_NUMBERED_ENTRIES
        || heard.sections.len() > MAX_VOICE_NUMBERED_SECTIONS
        || heard
            .sections
            .iter()
            .flat_map(|section| &section.entries)
            .any(too_long)
    {
        return Err(
            "the numbered list sent with that answer is larger than any screen shows".to_string(),
        );
    }
    Ok(())
}

/// The most other names one numbered item may carry: an agent's role, CLI
/// name and id, with room to spare.
const MAX_VOICE_NUMBERED_NAMES: usize = 8;

/// PR #1451 round 3, change 3 (PRD #1261): answer a bare number said against
/// the numbered list on screen, locally.
///
/// **No Commands backend call**, as for [`desktop_voice_choice`]: the
/// utterance is read by [`voice::numbers::answer`] against `heard` — the list
/// as it stood when the user spoke — and `generation`, the list's generation
/// on screen now. The webview dispatches the item chosen itself, through the
/// same checks a resolved dispatch meets.
#[tauri::command]
async fn desktop_voice_number(
    webview: Webview,
    utterance: String,
    heard: voice::numbers::VoiceNumberedList,
    generation: u64,
) -> Result<voice::numbers::NumberAnswer, String> {
    ensure_main_webview(&webview)?;
    if utterance.len() > MAX_UTTERANCE_BYTES {
        return Err(format!(
            "that answer is too long to send — {MAX_UTTERANCE_BYTES} bytes at most"
        ));
    }
    validate_voice_numbered(&heard)?;
    Ok(voice::numbers::answer(&utterance, &heard, generation))
}

/// PRD #1631: the most selections a webview may send for one form —
/// [`dot_agent_deck::question::MAX_QUESTIONS`], which is the most questions a
/// form carries.
const MAX_VOICE_FORM_SELECTIONS: usize = dot_agent_deck::question::MAX_QUESTIONS;

/// Refuse a form no real question could have produced: more selections than a
/// form has questions, more options than a question has, words longer than an
/// answer may be, or ids no deck mints.
fn validate_voice_question_form(
    deck_id: &str,
    agent_id: &str,
    question_id: &str,
    form: &[voice::question::Selection],
) -> Result<(), String> {
    let bad_id = |value: &str| value.is_empty() || value.len() > MAX_VOICE_DECK_ID_BYTES;
    if bad_id(deck_id)
        || bad_id(agent_id)
        || question_id.is_empty()
        || question_id.chars().count() > dot_agent_deck::question::MAX_ID_CHARS
        || form.len() > MAX_VOICE_FORM_SELECTIONS
        || form.iter().any(|selection| {
            selection.option_indices.len() > dot_agent_deck::question::MAX_OPTIONS
                || selection.text.as_deref().is_some_and(|text| {
                    text.chars().count() > dot_agent_deck::question::MAX_ANSWER_TEXT_CHARS
                })
        })
    {
        return Err("the answer sent with that utterance is not one this app offers".to_string());
    }
    Ok(())
}

/// PRD #1631: the question `agent_id` on `deck_id` is waiting on, as the
/// deck's snapshot has it now — never the webview's copy.
///
/// PRD #1666 part 2 (G-fix6): only the agent the daemon process `incarnation`
/// listed. A row under the same id from another process — a restarted daemon
/// numbers its agents again — is someone else's: the inner `Err` is the
/// sentence that says so ([`listed_by`]), and its question is not read as this
/// agent's.
async fn pending_question_on(
    state: &DesktopState,
    deck_id: &str,
    agent_id: &str,
    incarnation: &Incarnation,
) -> Result<Result<Option<crate::dto::DesktopPendingQuestion>, &'static str>, String> {
    let scope = crate::dto::DeckScope::resolve(Some(deck_id))?;
    let snapshot = crate::daemon_bridge::snapshot_of(scope.endpoint(), &state.daemon).await;
    let Some(agent) = snapshot
        .agents
        .into_iter()
        .find(|agent| agent.id == agent_id)
    else {
        return Ok(Ok(None));
    };
    Ok(listed_by(&agent.incarnation, incarnation).map(|()| agent.pending_question))
}

/// PRD #1666 part 2 (G-fix6): whether a row the daemon lists now, from process
/// `listed`, is the agent the webview holds from process `held` — `Err` with
/// the sentence both clients say when it is not: the gone sentence for another
/// process, the identity sentence when either names none.
fn listed_by(listed: &Incarnation, held: &Incarnation) -> Result<(), &'static str> {
    if listed.is_unnamed() || held.is_unnamed() {
        Err(dot_agent_deck::daemon_client::AGENT_IDENTITY_UNKNOWN)
    } else if !listed.same_process(held) {
        Err(dot_agent_deck::daemon_client::AGENT_GONE_AFTER_RESTART)
    } else {
        Ok(())
    }
}

/// PRD #1631: one utterance said on an agent's own screen while that agent
/// waits on a question — which of its options it picks, if it is about the
/// question at all ([`voice::question::resolve`]).
///
/// The question is read HERE, from the deck's snapshot, for
/// [`desktop_voice_resolve`]'s reason; the webview names which one it saw so
/// a question that changed meanwhile is reported as that rather than answered.
/// `form` and `awaiting_text` are the answer so far, the webview's state, and
/// are held to the snapshot's question before anything uses them. `agent` is
/// the name the pane shows, used only in a sentence.
///
/// A `not_answer` verdict is the webview's cue to resolve the utterance as a
/// command ([`desktop_voice_resolve`]). Nothing here sends anything to the
/// agent: [`desktop_voice_answer_question`] does, after the countdown.
/// `local_only` is the webview's typing mode (PR #1698): then nothing said is
/// sent to the Commands service, and only an option matched on this machine
/// answers the question. Absent reads as off, as an older webview sends it.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn desktop_voice_question(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    agent_id: String,
    agent: String,
    question_id: String,
    utterance: String,
    form: Vec<voice::question::Selection>,
    awaiting_text: Option<voice::question::TextSlot>,
    local_only: Option<bool>,
    incarnation: Option<String>,
) -> Result<voice::question::QuestionResult, String> {
    ensure_main_webview(&webview)?;
    // PRD #1666 part 2 (G-fix6): the daemon process that listed the agent the
    // pane shows. Absent, from an older webview or a deck that named none, is
    // unnamed, and no row is then this agent's.
    let incarnation = Incarnation::from(incarnation);
    if utterance.len() > MAX_UTTERANCE_BYTES {
        return Err(format!(
            "that answer is too long to send — {MAX_UTTERANCE_BYTES} bytes at most"
        ));
    }
    validate_voice_question_form(&deck_id, &agent_id, &question_id, &form)?;
    let agent = voice_agent_name(&agent);
    // Read per call, for `desktop_voice_resolve`'s reason, and off the async
    // runtime: it is a file read, and a stalled one must not hold up the
    // runtime every other command shares.
    let settings = tauri::async_runtime::spawn_blocking(|| {
        crate::settings::load_settings_without_decks()
            .voice
            .unwrap_or_default()
    })
    .await
    .map_err(|error| safe_message(format!("reading the voice settings failed: {error}")))?;
    let resolver = voice::resolver_for(&settings.intent, Arc::new(KeychainSecretStore::new()));
    let question = match pending_question_on(&state, &deck_id, &agent_id, &incarnation).await? {
        Ok(question) => question,
        Err(sentence) => {
            return Ok(voice::question::QuestionResult {
                verdict: voice::question::QuestionVerdict::Refused {
                    sentence: sentence.to_string(),
                },
                resolve_ms: None,
                backend: resolver.backend_name(),
            });
        }
    };
    let Some(question) = question else {
        // Nothing is waiting any more: the utterance is the user's next
        // command, not an answer to a question that is gone.
        return Ok(voice::question::QuestionResult {
            verdict: voice::question::QuestionVerdict::NotAnswer,
            resolve_ms: None,
            backend: resolver.backend_name(),
        });
    };
    if question.id != question_id {
        return Ok(voice::question::QuestionResult {
            verdict: voice::question::QuestionVerdict::Refused {
                sentence: voice::question::QUESTION_MOVED_ON.to_string(),
            },
            resolve_ms: None,
            backend: resolver.backend_name(),
        });
    }
    Ok(voice::question::resolve(
        resolver.as_ref(),
        &agent,
        &question,
        &form,
        awaiting_text,
        voice::Transcript::new(utterance),
        local_only.unwrap_or(false),
    )
    .await)
}

/// The bound on one answer once the deck's link is held, for
/// `claim_focus_on`'s reason: a wedged daemon must not hold the command open.
/// A held answer is written to a waiting producer and a keys answer types at
/// most a few keys with a short gap, so this is generous.
const VOICE_ANSWER_TIMEOUT: Duration = Duration::from_secs(15);

/// PRD #1631: send a whole answered form, after the webview's countdown.
///
/// Checked against the deck's snapshot first — the same question, every
/// selection still valid, every question answered, and the "always" option
/// confirmed ([`voice::question::check_form`]) — and only then sent, through
/// `DaemonClient::answer_question_while`, which withholds the request from a
/// daemon that does not advertise `answer-question`. Every outcome, the
/// daemon's refusals included, comes back as a sentence for the outcome row.
///
/// **Bound to the question's revision** (`revision`, audit A4): the one the
/// webview read, which must still be the snapshot's, and which the daemon is
/// told so it refuses the answer if the question was registered again under
/// the same id before the request lands.
///
/// **Sent under the panel's lease** (`lease`, audit A8): the panel cancels it
/// ([`desktop_voice_answer_cancel`]) the moment the answer stops being wanted,
/// and the lease is `answer_question_while`'s `still_wanted` gate, checked
/// immediately before the request is written — so a pane change during a
/// stalled snapshot read or link sends nothing, and one that lands after the
/// write is reported as too late rather than as nothing sent.
///
/// **Generic over the Tauri runtime** (PRD #1666 part 2, G-fix5) and nothing
/// else: the app registers it on its own runtime, and a test registers the same
/// command on [`tauri::test::MockRuntime`] and invokes it over IPC, so the pin
/// on its incarnation binding runs this body rather than a copy of it.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn desktop_voice_answer_question<R: tauri::Runtime>(
    webview: Webview<R>,
    state: State<'_, DesktopState>,
    deck_id: String,
    agent_id: String,
    agent: String,
    question_id: String,
    form: Vec<voice::question::Selection>,
    confirmed_always: bool,
    lease: String,
    revision: Option<u64>,
    incarnation: Option<String>,
) -> Result<voice::question::AnswerOutcome, String> {
    ensure_main_webview(&webview)?;
    validate_voice_question_form(&deck_id, &agent_id, &question_id, &form)?;
    if !voice::lease::is_valid_lease(&lease) {
        return Err("the answer sent with that utterance is not one this app offers".to_string());
    }
    // PRD #1666 part 3 (Q35): the lease names the answer to the daemon too, so
    // a snapshot's settlement naming it tells the panel what became of its own
    // answer when this request times out.
    let client_token = lease.parse::<u64>().ok();
    let lease = state.voice_answer_leases.begin(&lease);
    let agent = voice_agent_name(&agent);
    // PRD #1666 part 2 (G-fix6): the question of the agent that process
    // listed; a successor's row under the same id is refused before anything
    // is sent, with the sentence that says why.
    let held = Incarnation::from(incarnation.clone());
    let question = pending_question_on(&state, &deck_id, &agent_id, &held)
        .await?
        .map_err(str::to_string)?;
    let Some(question) = question else {
        return Ok(voice::question::AnswerOutcome {
            kind: "refused",
            code: Some("no_pending_question"),
            sentence: "No question is waiting in this agent.".to_string(),
        });
    };
    if let Err(refused) =
        voice::question::check_form(&agent, &question, &question_id, &form, confirmed_always)
    {
        return Ok(refused);
    }
    // Audit A4: the registration the webview resolved the answer against must
    // still be the pending one, and the daemon is told which one it is.
    let revision = match voice::question::check_revision(revision, question.revision) {
        Ok(revision) => revision,
        Err(stale) => return Ok(stale),
    };
    let answers = voice::question::answers_of(&form);
    // PRD #1666 part 2 (G-fix5): a send the binding refused wrote nothing, so
    // it is reported as the refusal it is — never as an answer that "may have
    // been sent", which is what a failure after the lease's gate reads as.
    let refused = std::sync::Mutex::new(None::<String>);
    let leased = voice::lease::send_leased(&lease, |still_wanted| async {
        if !still_wanted() {
            return Ok(dot_agent_deck::daemon_client::AnswerReport::Superseded);
        }
        let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
        let daemon = state.daemon.trusted(scope.endpoint()).await?;
        daemon.require_compatible()?;
        // PRD #1666 part 2 (G-fix4): bound to the daemon process that listed
        // the agent the panel shows, so a successor that numbered an unrelated
        // agent with this id is not answered.
        let client = daemon
            .client
            .bound_to(Incarnation::from(incarnation.clone()));
        let sent = client.answer_question_with_token_while(
            still_wanted,
            &agent_id,
            &question_id,
            revision,
            answers,
            confirmed_always,
            client_token,
        );
        match tokio::time::timeout(VOICE_ANSWER_TIMEOUT, sent).await {
            Ok(Err(
                error @ (dot_agent_deck::daemon_client::ClientError::DaemonRestarted
                | dot_agent_deck::daemon_client::ClientError::DaemonUnnamed),
            )) => {
                let sentence = error.to_string();
                *refused.lock().unwrap_or_else(|p| p.into_inner()) = Some(sentence.clone());
                Err(sentence)
            }
            Ok(report) => report.map_err(|error| safe_message(error.to_string())),
            Err(_) => Err("the deck did not answer in time".to_string()),
        }
    })
    .await;
    if let Some(sentence) = refused.into_inner().unwrap_or_else(|p| p.into_inner()) {
        return Err(sentence);
    }
    let leased = leased?;
    Ok(voice::question::leased_outcome(
        &agent, &question, &form, leased,
    ))
}

/// PRD #1631 (audit A8): the voice panel no longer wants the answer it is
/// sending under `lease` — see [`desktop_voice_answer_question`]. Never
/// refused, and a no-op for a lease no send names.
#[tauri::command]
fn desktop_voice_answer_cancel(
    webview: Webview,
    state: State<'_, DesktopState>,
    lease: String,
) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    if voice::lease::is_valid_lease(&lease) {
        state.voice_answer_leases.cancel(&lease);
    }
    Ok(())
}

/// The pane's name as the webview sent it, made safe for a sentence and
/// bounded — it is only ever quoted.
fn voice_agent_name(agent: &str) -> String {
    let name: String = crate::dto::safe_display_text(agent)
        .chars()
        .take(MAX_VOICE_AGENT_NAME_CHARS)
        .collect();
    if name.trim().is_empty() {
        "This agent".to_string()
    } else {
        name
    }
}

/// The longest pane name a voice sentence quotes.
const MAX_VOICE_AGENT_NAME_CHARS: usize = 120;

/// [`desktop_voice_choice`] once the live state is read. The decks are the
/// ones a resolve would have offered; for [`voice::SWITCH_DECK_ROW`] they are
/// keyed by the Deck selector's token, as that row's candidates are, and a
/// deck the selector does not list is not live for it.
fn answer_declared_choice(
    utterance: &str,
    action: &str,
    offered: &[voice::ResolvedParam],
    agents: &[voice::DesktopAgent],
    agents_deck: Option<&str>,
    observed: &[crate::dto::ObservedDeckDto],
    declared: VoiceDeclaration<'_>,
) -> voice::ChoiceAnswer {
    // PRD #2374 (PR #2378 review): the deck `agents` are on is marked, so a
    // candidate on another daemon is checked against that daemon's agents.
    let mut decks = voice_decks(observed, declared.deck_step, agents_deck);
    with_other_agents(&mut decks, declared.other_agents);
    let selections = selector_voice_decks(declared.endpoints, &mut decks, declared.deck_step);
    if action == voice::SWITCH_DECK_ROW {
        decks = decks
            .into_iter()
            .filter_map(|mut deck| {
                deck.id = selections.get(&deck.id)?.token.clone();
                Some(deck)
            })
            .collect();
    }
    voice::choice::answer(
        utterance,
        offered,
        &voice::choice::ChoiceLive {
            agents,
            decks: &decks,
            directories: declared.directories,
            new_agent: declared.new_agent,
        },
    )
}

/// PRD #1195 M3 — the Deck selector's decks, for `switch_deck`: every deck it
/// lists that [`voice_decks`] did not already take from the observed fleet is
/// appended to `decks`, and the answer maps EVERY deck in `decks` that the
/// selector lists to the token the selector stores for it — and, for a remote
/// row, the address it had when read ([`voice::VoiceDeckIdentity`]), which the
/// webview compares with the row before it writes the switch.
///
/// # Why the observed fleet is not enough
///
/// [`voice_decks`] reads `snapshot.observed`, which is what the app CONNECTS
/// to — and under a single-deck selection that is exactly one deck, the one on
/// screen (`EndpointSettings::connectable_endpoints`). Resolving a switch
/// against it would leave "switch deck to the build box" one answer, "no deck
/// matches", for every deck but the current one. The selector lists `local`
/// and every `[[endpoints.remote]]` row (`deckChoices` in
/// `desktop/src/lib/endpoints.ts`), so that is the list read here, from the
/// section the webview's selector is rendering, sent with the utterance (see
/// [`desktop_voice_resolve`]'s `endpoints`). `None` — a webview that sent none —
/// lists the local deck alone.
///
/// # Keys and labels
///
/// Each appended deck is keyed the way the fleet would key it — the endpoint's
/// wire id, or [`crate::dto::unconfigured_deck_id`] for a row with no socket
/// path — so a deck that later connects keeps its key, and labelled the way the
/// overview labels it. It is appended as unable to take a new agent, since the
/// New agent dialog lists only decks the app is connected to: with the deck
/// step's own short reason when the step names one, otherwise
/// [`voice::DECK_NOT_CONNECTED`], or [`voice::DECK_NO_ADDRESS`] for a row with
/// no address. That keeps the New agent flow exactly
/// as it was — it never offers or preselects such a deck — while
/// `switch_deck`, which ignores that reason, can switch to it.
///
/// # Past [`MAX_VOICE_SELECTOR_ROWS`]
///
/// A section with more remote rows than that adds none of them — the local
/// deck is still added — while every row still maps a deck already in `decks`
/// to its token, so a switch to an observed deck is addressed as before. A
/// switch to a deck only the selector lists then matches nothing, and
/// [`resolve_declared_utterance`] says why.
///
/// # All daemons (issue #1491)
///
/// The selector's first entry is appended too, as [`voice::ALL_DECKS_ID`]
/// labelled [`voice::ALL_DECKS_LABEL`] and mapped to the `all` token, so "select
/// all daemons" switches to it through the same write a click makes. It is a
/// selection rather than a deck, which is why it carries
/// [`voice::DECK_IS_EVERY_DAEMON`]: the reason keeps it out of the New agent
/// dialog — listed to the model as a deck a new agent cannot start on, never
/// preselected, refused with that reason when named there — exactly as a deck
/// the app is not connected to is. It is added past
/// [`MAX_VOICE_SELECTOR_ROWS`] as well, since the selector always lists it.
fn selector_voice_decks(
    endpoints: Option<&crate::settings::EndpointSettings>,
    decks: &mut Vec<voice::VoiceDeck>,
    deck_step: Option<&[voice::VoiceDeckChoice]>,
) -> HashMap<String, voice::VoiceDeckSelection> {
    use dot_agent_deck::daemon_client::Endpoint;
    let step_reason = |deck_id: &str| {
        deck_step
            .and_then(|step| step.iter().find(|choice| choice.deck_id == deck_id))
            .and_then(|choice| choice.reason.clone())
    };
    let local = crate::dto::deck_wire_id(&crate::local_deck::local_endpoint());
    // All daemons and the local deck carry no identity: neither has a remote
    // address that Settings can change under its token.
    let mut listed: Vec<(voice::VoiceDeck, voice::VoiceDeckSelection)> = vec![(
        voice::VoiceDeck {
            unavailable: Some(
                step_reason(&local).unwrap_or_else(|| voice::DECK_NOT_CONNECTED.to_string()),
            ),
            id: local,
            label: "Local daemon".to_string(),
            address: None,
            local: true,
            holds_agents: false,
            agents: Default::default(),
        },
        voice::VoiceDeckSelection {
            token: crate::settings::LOCAL_SELECTION_TOKEN.to_string(),
            identity: None,
        },
    )];
    listed.push((
        voice::VoiceDeck {
            id: voice::ALL_DECKS_ID.to_string(),
            label: voice::ALL_DECKS_LABEL.to_string(),
            address: None,
            local: false,
            unavailable: Some(voice::DECK_IS_EVERY_DAEMON.to_string()),
            holds_agents: false,
            agents: Default::default(),
        },
        voice::VoiceDeckSelection {
            token: crate::settings::ALL_SELECTION_TOKEN.to_string(),
            identity: None,
        },
    ));
    for row in endpoints
        .map(|section| section.remote.as_slice())
        .unwrap_or_default()
    {
        let (id, label, fallback) = match row.endpoint() {
            Some(remote) => {
                let endpoint = Endpoint::Remote(remote);
                (
                    crate::dto::deck_wire_id(&endpoint),
                    crate::dto::deck_path_text(&endpoint),
                    voice::DECK_NOT_CONNECTED,
                )
            }
            None => (
                crate::dto::unconfigured_deck_id(&row.id),
                crate::dto::safe_display_text(row.describe()),
                voice::DECK_NO_ADDRESS,
            ),
        };
        let unavailable = Some(step_reason(&id).unwrap_or_else(|| fallback.to_string()));
        let address = (!label.trim().is_empty()).then_some(label);
        // Issue #1426: called by its name when it has one, answering to its
        // address as well — the same shape `voice_decks` gives it.
        let (label, address) = match (&row.name, address) {
            (Some(name), address) => (name.as_str().to_string(), address),
            (None, Some(address)) => (address, None),
            (None, None) => ("Remote daemon".to_string(), None),
        };
        listed.push((
            voice::VoiceDeck {
                label,
                address,
                id,
                local: false,
                unavailable,
                holds_agents: false,
                agents: Default::default(),
            },
            voice::VoiceDeckSelection {
                token: row.id.as_str().to_string(),
                identity: Some(voice::VoiceDeckIdentity {
                    host: row.host.as_str().to_string(),
                    user: row.user.as_ref().map(|user| user.as_str().to_string()),
                    port: row.port.get(),
                    socket: row
                        .socket
                        .as_ref()
                        .map(|socket| socket.as_str().to_string()),
                    identity: row
                        .identity
                        .as_ref()
                        .map(|identity| identity.as_str().to_string()),
                    jump: row.jump.as_ref().map(|jump| jump.as_str().to_string()),
                }),
            },
        ));
    }
    // Past the bound the remote rows still MAP the decks already here — an
    // observed deck the selector lists keeps its token — but none is added.
    let adds_remote = selector_rows_beyond_voice(endpoints).is_none();
    let mut selections = HashMap::new();
    for (deck, selection) in listed {
        let always = deck.local || deck.id == voice::ALL_DECKS_ID;
        if (always || adds_remote) && !decks.iter().any(|known| known.id == deck.id) {
            decks.push(deck.clone());
        }
        selections.entry(deck.id).or_insert(selection);
    }
    selections
}

/// PRD #2374 (PR #2378 review) — under All daemons, every OTHER observed deck's
/// agents, by deck id, in the observed order, as the app last showed them
/// ([`crate::terminal::DesktopState::shown_agents`]): read from memory, so no
/// utterance waits on another daemon. A deck that is not connected or has no
/// agents is left out. Empty when one deck is observed, which is every
/// single-deck selection.
fn other_deck_agents(
    shown: &std::sync::Mutex<HashMap<String, Vec<voice::DesktopAgent>>>,
    observed: &[crate::dto::ObservedDeckDto],
    selected: &str,
) -> Vec<(String, Vec<voice::DesktopAgent>)> {
    if observed.len() < 2 {
        return Vec::new();
    }
    let shown = shown
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    observed
        .iter()
        .filter(|deck| deck.deck_id != selected)
        .filter_map(|deck| {
            shown
                .get(&deck.deck_id)
                .filter(|agents| !agents.is_empty())
                .map(|agents| (deck.deck_id.clone(), agents.clone()))
        })
        .collect()
}

/// PRD #2374 (PR #2378 review) — `other` agents onto their decks in `decks`
/// ([`voice::VoiceDeck::agents`]). The deck that holds the selected deck's
/// agents takes none: those are the agents voice is handed already.
fn with_other_agents(decks: &mut [voice::VoiceDeck], other: &[(String, Vec<voice::DesktopAgent>)]) {
    for deck in decks.iter_mut().filter(|deck| !deck.holds_agents) {
        if let Some((_, agents)) = other.iter().find(|(id, _)| *id == deck.id) {
            deck.agents = voice::DeckAgents(agents.clone());
        }
    }
}

/// The decks a spoken `deck_ref` resolves against (PRD #1223): the snapshot's
/// own `observed` list — every deck the app connects to, named the way the
/// overview names it — rather than anything the webview sends.
///
/// **The whole fleet, unlike the agents above**, which are the selected deck's.
/// An agent reference means "one I can see", so it stays on the deck in view; a
/// deck reference exists to name a deck OTHER than the one in view.
///
/// The label is `deckName`'s (`desktop/src/lib/displayText.ts`): "Local deck"
/// for the local endpoint, and for a remote one its name in the deck list, or
/// its `user@host[:port]` address when it has no usable name (issue #1426) — so
/// a report or an ambiguity sentence names a deck the way the screen does. A
/// named deck still answers to its address, but only the label is sent to the
/// Commands endpoint ([`voice::prompt::state`]).
///
/// **Eligibility is the webview's `deck_step`**, the New agent dialog's deck
/// step as it stands ([`voice::VoiceDeckChoice`] says why that one piece is
/// declared): a deck it gives a short reason keeps that reason, word for word,
/// and a deck it does not declare at all is one the webview's fleet has not
/// heard from
/// ([`voice::DECK_NOT_REPORTED`]). With no declaration every deck is taken as
/// eligible, which is what voice assumed before it was told.
///
/// `agents_deck` is the wire id of the deck the agents voice resolves against
/// were read from — the snapshot's own `connection.deck_id` — and marks that
/// deck [`voice::VoiceDeck::holds_agents`], so an agent can be named by the
/// daemon it is on (issue #1495). `None` where no agent is resolved.
fn voice_decks(
    observed: &[crate::dto::ObservedDeckDto],
    deck_step: Option<&[voice::VoiceDeckChoice]>,
    agents_deck: Option<&str>,
) -> Vec<voice::VoiceDeck> {
    observed
        .iter()
        .map(|deck| {
            let local = deck.deck_kind != "remote";
            let unavailable = deck_step.and_then(|step| {
                match step.iter().find(|choice| choice.deck_id == deck.deck_id) {
                    Some(choice) => choice.reason.clone(),
                    None => Some(voice::DECK_NOT_REPORTED.to_string()),
                }
            });
            let address = (!local && !deck.label.trim().is_empty()).then(|| deck.label.clone());
            let (label, address) = match (&deck.name, address) {
                // Issue #1426: a named remote deck is called by its name, and
                // still answers to its address.
                (Some(name), address) if !local => (name.clone(), address),
                (_, Some(address)) => (address, None),
                _ if local => ("Local daemon".to_string(), None),
                _ => ("Remote daemon".to_string(), None),
            };
            voice::VoiceDeck {
                id: deck.deck_id.clone(),
                label,
                address,
                local,
                unavailable,
                holds_agents: agents_deck == Some(deck.deck_id.as_str()),
                agents: Default::default(),
            }
        })
        .collect()
}

/// How reading mode's next sentence is to be spoken (PRD #1497 D9):
/// the provider's text-to-speech, the operating system's voice, or nothing
/// and why. Read per call, for `desktop_voice_resolve`'s reason: a changed
/// Speech source or connection applies to the next sentence.
///
/// Reaches nothing: the answer is a function of the settings document.
#[tauri::command]
async fn desktop_voice_speech_plan(webview: Webview) -> Result<voice::speech::SpeechPlan, String> {
    ensure_main_webview(&webview)?;
    let settings = voice_settings_now().await?;
    Ok(voice::speech::plan_for(&settings))
}

/// The voice settings as they are now, read on a blocking thread: the speech
/// and reading commands are async, and the read is file I/O (PR #1617's
/// review).
async fn voice_settings_now() -> Result<crate::settings::VoiceSettings, String> {
    tauri::async_runtime::spawn_blocking(|| {
        crate::settings::load_settings_without_decks()
            .voice
            .unwrap_or_default()
    })
    .await
    .map_err(|error| safe_message(format!("the settings could not be read: {error}")))
}

/// The provider's audio for one sentence of reading mode (PRD #1497 M4), as
/// raw MP3 bytes the webview decodes and plays.
///
/// Spends the Commands connection's key, so the text is bounded here before
/// anything is sent ([`voice::speech::MAX_SPEECH_INPUT_CHARS`] after a byte
/// bound that refuses an oversized IPC argument outright).
///
/// Refused, with nothing sent, unless reading's Settings switch is on, its
/// one-time notice has been shown — or `text` is that notice's exact words —
/// and the speech source resolves to the provider
/// ([`voice::speech::speech_permitted`], checked against the settings as they
/// are now, and again after the keychain read, immediately before the
/// request, when they must also still name the connection the request was
/// prepared for — [`voice::speech::permitted_on`]): the webview cannot use
/// this to send arbitrary text to the provider outside reading mode's consent,
/// nor before the user was told where replies go (re-audit R1). A save while
/// the request is in flight that no longer permits it — the switch off, the
/// notice not shown for a sentence other than the notice, or another
/// connection — cancels it ([`voice::speech::SpeechRevocation`]).
///
/// Each of those answers is a [`voice::speech::SpeechError::Refused`], told
/// apart from a failure so the webview never speaks a refused sentence with
/// the system voice instead.
#[tauri::command]
async fn desktop_voice_speech_audio(
    webview: Webview,
    voice_state: State<'_, VoiceState>,
    text: String,
) -> Result<Response, voice::speech::SpeechError> {
    use voice::speech::SpeechError;
    ensure_main_webview(&webview).map_err(SpeechError::failed)?;
    // Four bytes a character at most, so this refuses nothing the character
    // bound would keep.
    if text.len() > voice::speech::MAX_SPEECH_INPUT_CHARS * 4 {
        return Err(SpeechError::failed("that is too long to speak"));
    }
    // Registered before the first settings read, so every save from here on
    // is held against this request — one that lands before its connection
    // is known included (PR #1617's fourth review).
    let ticket = voice_state.speech.register(&text);
    let settings = voice_settings_now().await.map_err(SpeechError::failed)?;
    voice::speech::speech_permitted(&settings, &text).map_err(SpeechError::refused)?;
    let crate::settings::VoiceSettings {
        intent, read_aloud, ..
    } = settings;
    let revoked = voice_state.speech.prepared_for(ticket, intent.clone());
    let audio = voice::speech::unless_revoked(
        voice::speech::synthesise(
            &intent,
            &read_aloud,
            Arc::new(KeychainSecretStore::new()),
            &text,
            || async { voice::speech::permitted_on(&voice_settings_now().await?, &intent, &text) },
        ),
        revoked,
    )
    .await?;
    Ok(Response::new(audio))
}

/// PRD #1497 M5 — start reading one agent: its turns, permission prompts and
/// errors become sentences sent down `on_sentence` until
/// [`desktop_voice_reading_stop`], the Settings switch turned off, or the
/// webview dropping the channel. The webview starts one per agent on the deck
/// it reads (decision 3 of 2026-10-09), so many run at once.
///
/// # What it refuses, in words
///
/// The Settings switch first (D4): reading sends agent replies to the Commands
/// connection, so with `[voice] reading` off — or on, with its one-time notice
/// not yet recorded as shown (audit A5) — it answers
/// [`ReadingStart::NotEnabled`] and nothing is subscribed. Then the agent's
/// type ([`voice::reading::agent_gap`]) and the deck's daemon
/// ([`voice::reading::DaemonTurnEvents`]), either of which answers
/// [`ReadingStart::Unavailable`] with why — a daemon too old to report finished
/// turns among them, which is about the whole deck ([`ReadingScope::Deck`]),
/// so the webview says it once for the deck rather than once per agent.
///
/// The deck is the one `deck_id` names, resolved against the observed set like
/// every deck-scoped action, never the selection.
///
/// # The reply stays here
///
/// Summaries are made Rust-side ([`voice::reading::read_turns`]) through the
/// Commands connection, read per turn, so the agent's final reply never
/// crosses into the webview — only the finished sentence does.
///
/// Generic over the runtime (PRD #1666 part 2, G-fix7) so a test registers this
/// command on [`tauri::test::MockRuntime`] and invokes it over IPC, so the pin
/// on its row check runs this body rather than a copy of it.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn desktop_voice_reading_start<R: tauri::Runtime>(
    webview: Webview<R>,
    state: State<'_, DesktopState>,
    voice_state: State<'_, VoiceState>,
    deck_id: String,
    agent_id: String,
    agent_label: String,
    on_sentence: Channel<voice::reading::ReadingSentence>,
    incarnation: Option<String>,
) -> Result<ReadingStart, String> {
    ensure_main_webview(&webview)?;
    // PRD #1666 part 2 (G-fix6): the daemon process that listed the agent.
    let incarnation = Incarnation::from(incarnation);
    let bad = |value: &str| value.is_empty() || value.len() > MAX_VOICE_DECK_ID_BYTES;
    if bad(&deck_id) || bad(&agent_id) || agent_label.len() > MAX_VOICE_DECK_ID_BYTES {
        return Err("the agent sent with that command is not one a pane shows".to_string());
    }
    // Taken before anything is awaited: the switch turned off on a save makes
    // this one stale, and it is then never installed.
    let ticket = voice_state.reading.begin();
    let settings = voice_settings_now().await?;
    // Audit A5: the switch on AND its one-time notice shown, so no reply is
    // subscribed to before the user was told where it goes.
    if !settings.reading_permitted() {
        return Ok(ReadingStart::not_enabled());
    }
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let snapshot = daemon_bridge::snapshot_of(scope.endpoint(), &state.daemon).await;
    // G-fix6: only the row that process listed. A row under the same id from
    // a successor is an unrelated agent, whose replies are not this one's: the
    // agent the webview holds is gone, and nothing is subscribed to.
    let listed = snapshot.agents.iter().find(|agent| agent.id == agent_id);
    if listed.is_some_and(|agent| listed_by(&agent.incarnation, &incarnation).is_err()) {
        return Ok(ReadingStart::Gone);
    }
    let agent_type = listed.map(|agent| agent.agent_type.clone());
    if let Some(gap) = agent_type.as_deref().and_then(voice::reading::agent_gap) {
        return Ok(ReadingStart::Unavailable {
            sentence: voice::reading::unavailable_sentence(&gap),
            scope: ReadingScope::Agent,
        });
    }
    let unavailable = |reason: &str| ReadingStart::Unavailable {
        sentence: voice::reading::unavailable_sentence(reason),
        scope: ReadingScope::Deck,
    };
    let daemon = match state.daemon.trusted(scope.endpoint()).await {
        Ok(daemon) if daemon.require_compatible().is_ok() => daemon,
        _ => return Ok(unavailable(voice::reading::DAEMON_UNREACHABLE)),
    };
    let target = voice::reading::ReadingTarget {
        deck_id,
        agent_id,
        agent_type,
    };
    // Bound to that process too, so a deck restarted after the listing serves
    // its replies to nobody here.
    let source =
        voice::reading::DaemonTurnEvents::new(Arc::new(daemon.client.bound_to(incarnation)));
    let events = match voice::reading::TurnEventSource::subscribe(&source, &target).await {
        Ok(events) => events,
        // The agent exited between being listed and being subscribed.
        Err(reason) if reason == voice::reading::AGENT_GONE => return Ok(ReadingStart::Gone),
        // The deck answered and refused this agent only, for now: it serves
        // as many reply streams as it allows (audit A4).
        Err(reason) if reason == voice::reading::TOO_MANY_READERS => {
            return Ok(ReadingStart::Busy {
                sentence: voice::reading::unavailable_sentence(&reason),
            });
        }
        Err(reason) => return Ok(unavailable(&reason)),
    };
    // PR #1617's review: the opt-in, read again now that the subscription
    // answered — it may have been turned off while it was being confirmed.
    let Ok(events) =
        reading_events_still_consented(voice_settings_now().await?.reading_permitted(), events)
    else {
        return Ok(ReadingStart::not_enabled());
    };
    let Ok(events) = reading_events_still_in_scope(&scope, events) else {
        return Ok(unavailable(voice::reading::DECK_CHANGED));
    };
    let agent = voice::summary::agent_name(&agent_label);
    let ender = on_sentence.clone();
    let summariser = settings_summariser();
    let started = voice_state.reading.start(
        ticket,
        move || async move {
            voice::reading::read_turns(&agent, events, &summariser, |sentence| {
                on_sentence.send(sentence).is_ok()
            })
            .await;
        },
        Box::new(move || {
            let _ = ender.send(voice::reading::ended_sentence());
        }),
    );
    Ok(match started {
        Ok(session) => ReadingStart::Started { session },
        Err(StaleStart::Revoked) => ReadingStart::not_enabled(),
    })
}

/// PR #1617's review: reading's opt-in is read once more after the
/// subscription answered, immediately before the session is installed. With it
/// off the session is refused and `events` is dropped, which closes the
/// subscription.
fn reading_events_still_consented(
    permitted: bool,
    events: voice::reading::TurnEvents,
) -> Result<voice::reading::TurnEvents, ()> {
    if permitted { Ok(events) } else { Err(()) }
}

/// Audit AU-S1: reading's subscription outlives the start, so its deck is
/// checked once more after the subscription answered and right before the
/// session is installed — the publication point [`crate::dto::DeckScope::revalidate`]
/// exists for. A deck that left the fleet (or a fleet that moved) while the
/// subscription was being confirmed is refused, and `events` is dropped, which
/// closes the subscription.
fn reading_events_still_in_scope(
    scope: &crate::dto::DeckScope,
    events: voice::reading::TurnEvents,
) -> Result<voice::reading::TurnEvents, String> {
    scope.revalidate()?;
    Ok(events)
}

/// PRD #1497 M5 — end the reading session `session` named, if it is still
/// running. Idempotent: a session already ended is left alone, and no other
/// session is touched.
#[tauri::command]
async fn desktop_voice_reading_stop(
    webview: Webview,
    voice_state: State<'_, VoiceState>,
    session: u64,
) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    voice_state.reading.stop(session);
    Ok(())
}

/// What [`desktop_voice_reading_start`] answers.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum ReadingStart {
    /// Reading started; `session` is what stops it.
    Started { session: u64 },
    /// The Settings switch is off (D4).
    NotEnabled { sentence: String },
    /// Reading cannot run for this agent on this daemon, and `scope` says
    /// whether that is about this agent or the whole deck.
    Unavailable {
        sentence: String,
        scope: ReadingScope,
    },
    /// The agent is no longer on its deck: nothing to read, and nothing to
    /// say — the webview stops reading it, as when its events close.
    Gone,
    /// The agent's deck already serves as many reply streams as it allows,
    /// across every window reading it (audit A4). About this agent and for
    /// now: the webview tries it again, a bounded number of times, as its own
    /// sessions on that deck end.
    Busy { sentence: String },
}

/// What a [`ReadingStart::Unavailable`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum ReadingScope {
    /// This agent only: its type reports no turn ends.
    Agent,
    /// The deck: its daemon is too old, did not answer, or left the decks.
    Deck,
}

impl ReadingStart {
    fn not_enabled() -> Self {
        Self::NotEnabled {
            sentence: voice::reading::READING_NOT_ENABLED.to_string(),
        }
    }
}

/// Tells the webview a session ended on this side (a
/// [`voice::reading::ReadingSentenceKind::Ended`] sentence down its channel).
type ReadingEnder = Box<dyn FnOnce() + Send>;

/// The reading sessions this app runs: one per agent being read (decision 3
/// of 2026-10-09: every agent on the deck being viewed). Each one's turn
/// events come from the agent's deck, subscribed per session
/// ([`voice::reading::DaemonTurnEvents`]).
pub(crate) struct ReadingSessions {
    state: Arc<std::sync::Mutex<ReadingState>>,
    next: std::sync::atomic::AtomicU64,
}

#[derive(Default)]
struct ReadingState {
    current: std::collections::HashMap<u64, ReadingSession>,
    /// The ticket of the latest start ([`ReadingSessions::begin`]).
    latest_start: u64,
    /// Every start up to this ticket began before the switch was last turned
    /// off ([`ReadingSessions::end_unless_consented`]).
    revoked_through: u64,
    /// Sessions whose task is spawned and not yet in `current`
    /// ([`ReadingSessions::start`]).
    installing: std::collections::HashSet<u64>,
    /// Of `installing`, those whose task already ended: never put in
    /// `current` (audit A3, a session closed before its start answered).
    ended_early: std::collections::HashSet<u64>,
}

/// Held by a session's task for as long as it runs: when the task ends — by
/// itself, because the agent's events ended, or aborted — it takes its
/// session out of [`ReadingState::current`], so a session that closed
/// naturally does not stay registered (audit A3).
struct SessionRegistration {
    state: std::sync::Weak<std::sync::Mutex<ReadingState>>,
    id: u64,
}

impl Drop for SessionRegistration {
    fn drop(&mut self) {
        let Some(state) = self.state.upgrade() else {
            return;
        };
        let mut state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.current.remove(&self.id).is_none() && state.installing.contains(&self.id) {
            state.ended_early.insert(self.id);
        }
    }
}

struct ReadingSession {
    task: tauri::async_runtime::JoinHandle<()>,
    ender: ReadingEnder,
}

/// A start in progress, from [`ReadingSessions::begin`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReadingTicket(u64);

/// Why [`ReadingSessions::start`] installed nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StaleStart {
    /// The switch was turned off after this start began.
    Revoked,
}

impl Default for ReadingSessions {
    fn default() -> Self {
        Self {
            state: Arc::new(std::sync::Mutex::new(ReadingState::default())),
            next: std::sync::atomic::AtomicU64::new(1),
        }
    }
}

impl ReadingSessions {
    fn state(&self) -> std::sync::MutexGuard<'_, ReadingState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A start begins.
    fn begin(&self) -> ReadingTicket {
        let mut state = self.state();
        state.latest_start += 1;
        ReadingTicket(state.latest_start)
    }

    /// Install the start `ticket` names — `task` spawned beside every other
    /// session — and name it, unless the switch was turned off since it
    /// began. A stale start spawns nothing, and `task` is dropped with
    /// whatever it holds (the subscription's receiver). `ender` is how
    /// [`Self::end_unless_consented`] tells the webview.
    ///
    /// The session leaves [`ReadingState::current`] when its task ends, on
    /// its own as well as when it is stopped (audit A3): a task that ended
    /// before it was installed — its agent's events closed while the start
    /// was answering — is never installed. The task is spawned with no lock
    /// held, because a runtime that is shutting down drops a spawned future
    /// at once, and its registration then takes the lock.
    fn start<F>(
        &self,
        ticket: ReadingTicket,
        task: impl FnOnce() -> F,
        ender: ReadingEnder,
    ) -> Result<u64, StaleStart>
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let id = {
            let mut state = self.state();
            if ticket.0 <= state.revoked_through {
                return Err(StaleStart::Revoked);
            }
            let id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            state.installing.insert(id);
            id
        };
        let registration = SessionRegistration {
            state: Arc::downgrade(&self.state),
            id,
        };
        let task = task();
        let task = tauri::async_runtime::spawn(async move {
            let _registration = registration;
            task.await;
        });
        let mut state = self.state();
        state.installing.remove(&id);
        if state.ended_early.remove(&id) {
            return Ok(id);
        }
        // Turned off while the task was being spawned: the save found nothing
        // to end, so this start ends here.
        if ticket.0 <= state.revoked_through {
            drop(state);
            task.abort();
            return Err(StaleStart::Revoked);
        }
        state.current.insert(id, ReadingSession { task, ender });
        Ok(id)
    }

    /// End `session` if it is running. The webview asked, so it is not told.
    fn stop(&self, session: u64) {
        let ended = self.state().current.remove(&session);
        if let Some(ended) = ended {
            ended.task.abort();
        }
    }

    /// Audit A-B1: the settings were saved, and with reading's switch off
    /// every session ends now — its task stops, so no further summary is
    /// requested — and the webview is told on each, so it drops the queued
    /// speech. Every start still in progress is made stale, so it is not
    /// installed after this. Answers whether reading is consented to.
    fn end_unless_consented(&self, settings: &DesktopSettings) -> bool {
        let consented = settings
            .voice
            .as_ref()
            .is_some_and(|voice| voice.reading == crate::settings::ReadingConsent::On);
        if consented {
            return true;
        }
        let ended: Vec<ReadingSession> = {
            let mut state = self.state();
            state.revoked_through = state.latest_start;
            state.current.drain().map(|(_, session)| session).collect()
        };
        for ended in ended {
            ended.task.abort();
            (ended.ender)();
        }
        false
    }
}

/// The real [`voice::reading::TurnSummariser`]: the settings read per call
/// (so a revoked opt-in stops the very next request), and the Commands
/// connection they name with its key from the keychain. The summariser runs
/// `load` on a blocking thread, as [`voice_settings_now`] does, because reading
/// runs on the shared async runtime and this is file I/O.
fn settings_summariser() -> voice::reading::SettingsSummariser {
    voice::reading::SettingsSummariser::new(
        Arc::new(|| {
            crate::settings::load_settings_without_decks()
                .voice
                .unwrap_or_default()
        }),
        Box::new(|intent, gate| {
            Box::new(
                voice::summary::HttpSummaryTransport::new(
                    voice::summary::protocol_for(intent),
                    Arc::new(KeychainSecretStore::new()),
                    intent.endpoint.clone(),
                )
                .gated(gate),
            )
        }),
    )
}

/// PRD #802 — what can be said on this screen, for the discovery overlay.
///
/// # It is the TABLE, annotated, and deliberately the same shape the model gets
///
/// The overlay's requirement is that it be *generated from the table, never a
/// maintained list*, so this returns exactly what [`voice::annotate`] hands the
/// intent backend: each row's `id`, its `description` and whether the current
/// screen can run it. Handing the webview a second, prettier projection would
/// be the maintained list under a better name — and the first time a row's
/// wording changed, the overlay and the model would be telling the user and the
/// model two different things.
///
/// **So the `description` a user reads here is a PROMPT**, written for a model
/// and reviewed as an interface (`commands.toml` says so at the column). That
/// is a real cost and it is the deliberate side of the trade: a separate
/// user-facing column would read better and would be a second wording to keep
/// in step, which is the whole defect class this table exists to close.
///
/// # No daemon round trip, no model, no state
///
/// Unlike [`desktop_voice_resolve`] this reaches nothing: the table is
/// `include_str!`d into the binary and the screen arrives as a parameter, so
/// the answer is a pure function of the two. It costs no `ListAgents`, spends
/// no credential, and is safe to call every time the overlay opens rather than
/// being cached into something that can go stale.
#[tauri::command]
async fn desktop_voice_commands(
    webview: Webview,
    screen: voice::Screen,
    directories: Option<voice::VoiceDirectories>,
    new_agent: Option<voice::VoiceNewAgent>,
) -> Result<Vec<voice::AnnotatedCommand>, String> {
    ensure_main_webview(&webview)?;
    if let Some(directories) = &directories {
        validate_voice_directories(directories)?;
    }
    if let Some(new_agent) = &new_agent {
        validate_voice_new_agent(new_agent)?;
    }
    Ok(voice_discovery(
        screen,
        directories.as_ref(),
        new_agent.as_ref(),
        // Read per call, for `desktop_voice_resolve`'s reason: the overlay says
        // what the NEXT utterance can do, so it follows the label choice too.
        crate::settings::load_settings_without_decks()
            .voice
            .unwrap_or_default()
            .labels,
        // PRD #2557: the list holds no Fleet view row while that view is
        // hidden, as the resolver sends none to the Commands backend.
        dot_agent_deck::features::show_desktop_fleet_view(),
    ))
}

/// [`desktop_voice_commands`]'s list once the flags and settings are read:
/// the table for whether the Fleet view shows ([`voice::table_for`]),
/// annotated for the screen. Separate so it runs without a webview.
fn voice_discovery(
    screen: voice::Screen,
    directories: Option<&voice::VoiceDirectories>,
    new_agent: Option<&voice::VoiceNewAgent>,
    labels: crate::settings::LabelSharing,
    show_fleet_view: bool,
) -> Vec<voice::AnnotatedCommand> {
    voice::annotate_for(
        voice::table_for(show_fleet_view),
        screen,
        directories,
        new_agent,
        labels,
    )
}

/// Put the newest saved document's deck selection into force (PRD #741 M7,
/// completed at M9).
///
/// # The newest saved document, not the caller's (issue #1620)
///
/// The caller publishes what it wrote to [`DesktopState::saved_selections`]
/// first, while it still holds the order its write was made in, and this
/// applies whatever is newest there, one save at a time. Two saves in quick
/// succession therefore end with the second one's deck list in force however
/// their deck work interleaves: see [`retarget_to_published`] and the
/// `selection_saves` module docs.
///
/// # Every settings save reaches here, and most of them changed no deck
///
/// The command that calls this is `desktop_set_settings`, which is also how a
/// theme, a zoom level and every future preference are written. So the work
/// below is split in two by [`selection_moved`], and getting that split wrong is
/// not a matter of efficiency: the switch half **detaches every terminal
/// session**, and running it unconditionally would tear down a user's live
/// panes because they changed the colour scheme.
///
/// # Always, because a save is rare and dropping a held classification is cheap
///
/// 1. **The selection is applied**, so `selected_endpoint()` — and therefore the
///    snapshot, the banner and the Stop/Replace gating — name the deck the
///    document now says.
/// 2. **The held handshake is dropped.** A classification describes one daemon;
///    after any save it may describe the wrong one, and holding it would report
///    the old deck's agent count beside the new deck's name for up to
///    `HANDSHAKE_REVALIDATE_INTERVAL`.
/// 3. **Every transport except the observed decks' is released** — rule 3 of
///    `endpoint_tunnels`, and the leak PRD #741 M7 names explicitly: without it
///    each selection change leaves an authenticated `ssh -N -L` child behind for
///    the life of the app. A lease already handed out survives this, so nothing
///    in flight is torn out from under — which since M9 includes a terminal
///    session's own lease, not merely the link's. **Observed decks**, plural,
///    since PRD #742 M2: under `Selection::All` that is every configured deck
///    with somewhere to connect to, and under any single-deck selection it is
///    the one deck `resolve()` names, which is what this line meant before.
///
/// # Only when the deck actually moved
///
/// 4. **Every terminal session is detached.** A session streams from ONE
///    daemon's PTY; after a selection change every one of them is showing the
///    deck the user has left. The same pairing `StopDaemon` and a restarting
///    `desktop_upgrade_daemon` already make, and for the same reason: a tile left attached to a deck that
///    is no longer selected is a tile whose keystrokes go to another machine's
///    agent.
/// 5. **The watcher is told** (M9). Its event subscription is a connection to
///    one daemon and a selection change does not end it, so without this it
///    would keep folding the old deck's broadcasts into the view that answers
///    the new deck's snapshots. See [`DesktopState::selection`].
/// 6. **A snapshot for the new deck is emitted** (M9). The watcher re-subscribes
///    within a moment and would emit one of its own on its next event or
///    reconcile tick, but "within five seconds" is not an answer to a click.
///    This is also the step that must not run on an ordinary save: against an
///    unreachable remote deck it costs a full connect timeout, and putting that
///    in front of a theme change would make the whole settings sheet feel stuck.
///
/// The order matters in two places: the sessions are detached before the tunnels
/// are released, so a detach frame still has a transport to travel over; and the
/// links are dropped before the tunnels, so a link cannot be re-established
/// against a transport that is on its way out.
async fn apply_selection(app: &AppHandle, state: &DesktopState) {
    let mut applied = state.saved_selections.in_order().await;
    let Some(moved) = retarget_to_published(state, &mut applied).await else {
        // A pass that held the order before this one already put the newest
        // saved list into force, and started its watchers and emitted for it.
        return;
    };
    // PRD #742 M3: OUTSIDE the `moved` gate, and that is the point of putting it
    // here rather than inside `retarget_selection`. Watchers follow the OBSERVED
    // SET, and adding a deck to a fleet grows that set without moving the deck
    // the screen resolves to — so gating this on `moved` would leave a newly
    // added deck permanently unwatched. `retarget_selection` has already ended
    // the departed decks' watchers; this starts the arrived ones', and does
    // nothing at all for a save that changed neither.
    ensure_snapshot_watchers(app, state);
    // Released before the emit, which can wait out a connect timeout against
    // an unreachable deck: the next save's deck work need not wait on it, and
    // the snapshot is of whatever deck is selected when it is taken.
    drop(applied);
    if !moved {
        return;
    }
    refresh_and_emit(app, &state.daemon).await;
}

/// A best-effort hint on the close dialog, bounded like the TUI's preview.
/// Issue #1958: also names the worktree to offer "keep worktree" for.
#[tauri::command]
async fn desktop_worktree_close_preview(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    pane_ids: Vec<String>,
    incarnation: Incarnation,
) -> Result<crate::dto::WorktreeCloseReport, String> {
    ensure_main_webview(&webview)?;
    Ok(worktree_close_preview_on(&state, &deck_id, pane_ids, incarnation).await)
}

/// The close dialog's preview: an empty report when it cannot be had within
/// the bound, so the dialog still asks — without the hint and without the
/// keep choice, which is offered only when the deck said it can keep.
async fn worktree_close_preview_on(
    state: &DesktopState,
    deck_id: &str,
    pane_ids: Vec<String>,
    incarnation: Incarnation,
) -> crate::dto::WorktreeCloseReport {
    if pane_ids.is_empty() {
        return crate::dto::WorktreeCloseReport::default();
    }
    tokio::time::timeout(Duration::from_millis(500), async {
        let scope = crate::dto::DeckScope::resolve(Some(deck_id)).ok()?;
        let daemon = state.daemon.trusted(scope.endpoint()).await.ok()?;
        daemon.require_compatible().ok()?;
        let client = daemon.client.bound_to(incarnation);
        let preview = client.worktree_close_preview(pane_ids).await.ok()?;
        // The keep choice needs the deck's word that it can keep. A set that
        // cannot be read offers no choice; the stop itself re-checks on its own
        // connection either way.
        let keep_worktree = match client.capabilities().await {
            Ok(capabilities) => preview
                .keep_worktree_choice(&capabilities)
                .map(str::to_owned),
            Err(_) => None,
        };
        Some(crate::dto::WorktreeCloseReport {
            kept: preview.kept_worktree,
            keep_worktree,
        })
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_default()
}

/// Issue #1073 — stop the daemon of the deck `deck_id` names, which on the
/// overview need not be the selected one.
///
/// The deck is resolved once, as [`stop_agent_action`] resolves it, and the
/// path is chosen per deck:
///
/// - **The wire verb** (`AttachRequest::StopDaemon`, issue #1049) whenever the
///   deck advertises it. The daemon runs the #770 refusal itself and stops
///   itself, so nothing here reads a pid or sends a signal — which is why it
///   is the only path that reaches a remote deck.
/// - **[`run_daemon_stop`]** for a local deck whose handshake or capability
///   query did not say it has the verb. It asks the daemon itself (PRD #1790
///   review F3): the wire verb when the daemon advertises it, the pid stop for
///   one that answered without it, "no daemon was running" when none is there,
///   and a refusal when the daemon did not answer. A forced stop of a local
///   deck is its pid stop too: escalating past a graceful stop needs a signal,
///   which a caller on the wire does not have.
/// - **A refusal** for a remote deck without the verb. The pid path takes a
///   `LocalEndpoint`, and over a forwarded socket its peer-credential lookup
///   would name the local `ssh` client (PRD #741 M2), so there is nothing safe
///   to send.
///
/// A refused stop returns before anything is torn down, so the deck's link and
/// terminals survive it, as they did when this arm stopped only the local deck.
pub(crate) async fn stop_daemon_action(
    state: &DesktopState,
    deck_id: &str,
    force: bool,
) -> Result<(crate::dto::DeckScope, String), DesktopActionError> {
    let scope = crate::dto::DeckScope::resolve(Some(deck_id))?;
    let endpoint = scope.endpoint().clone();
    let local = endpoint.as_local();
    let wire = match (force, local) {
        (true, Some(_)) => None,
        _ => match state.daemon.trusted(&endpoint).await {
            Ok(daemon) => {
                let supported = daemon
                    .client
                    .capabilities()
                    .await
                    .is_ok_and(|capabilities| {
                        capabilities.supports(dot_agent_deck::daemon_protocol::CAP_STOP_DAEMON)
                    });
                supported.then_some(daemon)
            }
            // A local deck that does not answer is `run_daemon_stop`'s to
            // report: no daemon was running, or a stop it could not check.
            Err(_) if local.is_some() => None,
            Err(error) => return Err(error.into()),
        },
    };
    let message = match (wire, local) {
        (Some(daemon), _) => match daemon.client.stop_daemon(force).await {
            // PRD #1790 review R10: the daemon's names for its agents, so the
            // refusal names what holds the stop up, as the TUI's does.
            Err(error @ StopError::Refused(_)) => {
                let names = daemon
                    .client
                    .list_agents()
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|record| Some((record.id, record.display_name?)))
                    .collect();
                return Err(stop_refusal_error(&error, &names));
            }
            outcome => wire_stop_message(outcome)?,
        },
        (None, Some(local)) => match run_daemon_stop(local, force).await {
            Err(error) => {
                return Err(stop_refusal_error(&error, &HashMap::new()));
            }
            outcome => pid_stop_message(outcome)?,
        },
        (None, None) => {
            return Err(crate::daemon_bridge::stop_daemon_reason(&endpoint, false)
                .unwrap_or_else(|| "This daemon cannot be stopped from this app.".into())
                .into());
        }
    };
    // PRD #741 M4(a): the daemon this link was established against is going
    // away, so the handshake held for it describes a process that is ending.
    state.daemon.invalidate(&endpoint).await;
    // PRD #1105: this deck's sessions only — every other deck's terminals
    // belong to daemons this action never touched.
    terminal::detach_deck(state, &endpoint).await;
    Ok((scope, message))
}

/// PRD #2662 M5b: `message`, and a sentence for each agent whose work the stop
/// lost.
fn with_lost_work(message: String, lost: &[String]) -> String {
    dot_agent_deck::daemon_stop::lost_work_lines(lost)
        .into_iter()
        .fold(message, |said, lost| format!("{said} {lost}."))
}

/// The pid stop's outcome in the words the desktop shows.
fn pid_stop_message(outcome: Result<StopOutcome, StopError>) -> Result<String, String> {
    match outcome {
        Ok(StopOutcome::NoDaemonRunning) => Ok("No daemon was running.".into()),
        Ok(StopOutcome::Stopped { pid }) => Ok(format!("Daemon stopped gracefully (pid {pid}).")),
        Ok(StopOutcome::ForceKilled { pid }) => Ok(format!("Daemon force-killed (pid {pid}).")),
        // Returned only to an agent in a Substrate actor, never to this app.
        Ok(StopOutcome::Requested) => Ok("The daemon accepted the stop.".into()),
        Ok(StopOutcome::LostWork { pid, lost }) => {
            let how = pid.map_or(Ok(StopOutcome::Requested), |pid| {
                Ok(StopOutcome::Stopped { pid })
            });
            Ok(with_lost_work(pid_stop_message(how)?, &lost))
        }
        Err(error) => Err(stop_refusal_text(&error)),
    }
}

/// The wire stop's outcome in the words the desktop shows (issue #1073).
///
/// `AcceptedNotConfirmed` is reported as what it is: the daemon said yes and
/// began stopping, and had not gone when the confirmation budget ran out.
/// Calling it stopped is the PRD #741 cautionary case — a stop path that
/// reported success for a daemon it had not seen go.
pub(crate) fn wire_stop_message(
    outcome: Result<WireStopOutcome, StopError>,
) -> Result<String, String> {
    match outcome {
        Ok(WireStopOutcome::NoDaemonRunning) => Ok("No daemon was running.".into()),
        Ok(WireStopOutcome::Stopped) => Ok("Daemon stopped gracefully.".into()),
        Ok(WireStopOutcome::AcceptedNotConfirmed) => Ok(
            "The daemon accepted the stop and is still shutting down; its agents are being closed."
                .into(),
        ),
        Ok(WireStopOutcome::LostWork { confirmed, lost }) => {
            let how = if confirmed {
                WireStopOutcome::Stopped
            } else {
                WireStopOutcome::AcceptedNotConfirmed
            };
            Ok(with_lost_work(wire_stop_message(Ok(how))?, &lost))
        }
        Err(error) => Err(stop_refusal_text(&error)),
    }
}

/// A failed stop as the app rejects with it, from either path.
///
/// PRD #1790 review R10: a refusal is the TUI's Stop refusal, line for line
/// ([`dot_agent_deck::daemon_stop::StopRefusalView`]): the daemon's own
/// summary, one line per agent that holds the stop up with what would become of
/// it, and the CLI's `--force` as the way to stop anyway (CLAUDE.md rule 22).
/// The agents are named from the daemon's `names`, and what would become of
/// each is the daemon's own forecast in its refusal: the desktop reads no
/// state directory of its own (linkage-check rule 12). Every other error is the
/// daemon's or the transport's own sentence.
fn stop_refusal_error(error: &StopError, names: &HashMap<String, String>) -> DesktopActionError {
    match dot_agent_deck::daemon_stop::StopRefusalView::from_error(error, None, names) {
        Some(view) => DesktopActionError::StopRefused((&view).into()),
        None => safe_message(error.to_string()).into(),
    }
}

/// A failed stop as one string: a refusal's lines, as [`stop_refusal_error`]
/// shows them, or the error's own sentence.
fn stop_refusal_text(error: &StopError) -> String {
    dot_agent_deck::daemon_stop::StopRefusalView::from_error(error, None, &HashMap::new())
        .map(|view| view.lines().join("\n"))
        .unwrap_or_else(|| safe_message(error.to_string()))
}

/// Stop one agent on the selected deck, and tear down **that deck's** terminal
/// session for it.
///
/// # ONE capture, and why this used to be two reads
///
/// This read `selected_endpoint()` twice: once through `trusted_daemon`, before
/// `DaemonLinks::trusted`, and again *after* `stop_agent(…).await` returned, to
/// decide which deck's session to detach. The first read pinned the stop to
/// deck A correctly. The second was a fresh question about a mutable global,
/// asked on the far side of a daemon round trip — so moving the selection while
/// the request was in flight stopped A's `planner` and detached **B's** same-id
/// session, closing a terminal on a machine this action never touched. Agent
/// ids are per-daemon monotonic integers, so the collision is the ordinary case
/// rather than a contrived one; editing the selected deck's *address* mid-stop
/// has the same shape.
///
/// The comment that used to sit at the detach asserted the two reads named the
/// same deck. They are separated by asynchronous daemon work and nothing holds
/// the selection still, so it was simply wrong.
///
/// [`crate::dto::DeckScope`] is the fix and the general form of it: capture the
/// deck once, before the first await, and let every later step — cleanup very
/// much included — read only the captured value.
///
/// # Split out for the same reason [`retarget_selection`] is
///
/// Everything here is testable and the snapshot emit around it is not. That is
/// what lets a test drive the *caller* against a scripted daemon with the
/// selection moved underneath it, rather than pinning `detach_agent_on` in
/// isolation and proving nothing about who calls it.
///
/// # The deck comes from the request (PRD #1223 U4)
///
/// `deck_id` is resolved with [`crate::dto::DeckScope::resolve`], as the start
/// actions resolve theirs, and never from the selection — so an agent started
/// on another deck from the overview under **All Decks** is stopped on THAT
/// deck. An id the app no longer observes is refused with the resolve error,
/// before anything is asked of any deck.
///
/// The stop is bounded by [`ORCHESTRATION_ROLE_STOP_TIMEOUT`], so a deck that takes
/// the connection and never answers ends the action with a sentence rather
/// than holding the confirmation open.
///
/// # Keeping the worktree (issue #1958)
///
/// [`StopHow::keep_worktree`] sends the stop through
/// `DaemonClient::stop_agent_keeping_worktree`, which refuses with nothing
/// sent when the deck does not advertise the keep — so a deck that cannot keep
/// stops nothing, rather than stopping the agent and removing the worktree the
/// user asked to keep. The refusal comes back as this action's error.
async fn stop_agent_action(
    state: &DesktopState,
    deck_id: &str,
    agent_id: &str,
    incarnation: &Incarnation,
    how: StopHow,
) -> Result<crate::dto::DeckScope, String> {
    validate_agent_id(agent_id)?;
    let scope = crate::dto::DeckScope::resolve(Some(deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    // PRD #1666 part 2 (G-fix4): bound to the daemon process that listed the
    // row, which may be long gone by the time a confirmation is accepted. A
    // successor that numbered an unrelated agent with this id is sent nothing.
    let client = daemon.client.bound_to(incarnation.clone());
    let stop = how.stop(&client, agent_id);
    match tokio::time::timeout(how.limit(), stop).await {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => return Err(safe_message(error.to_string())),
        Err(_) => {
            return Err(format!(
                "the daemon did not answer the stop within {}s",
                how.limit().as_secs()
            ));
        }
    }
    // Preserve a working attachment when stop fails: this line is after the `?`
    // above, so a refused stop leaves the terminal alone. Once the daemon
    // confirms, remove the registry entry promptly; the stream reader will also
    // observe STREAM_END and is generation-guarded against removing a newer
    // attachment.
    //
    // The deck is the SCOPE's — the one this operation authenticated against
    // and stopped the agent on — and never a fresh read of the selection.
    terminal::detach_agent_on(state, &scope.identity(), agent_id, incarnation).await;
    Ok(scope)
}

/// Issue #1958: what an orchestration's keep close says when the daemon did not
/// say within [`ORCHESTRATION_ROLE_STOP_TIMEOUT`] whether it can keep the
/// worktree. Nothing was closed.
fn keep_capability_unanswered_message() -> String {
    format!(
        "the daemon did not say within {}s whether it can keep the worktree, so no role was \
         closed",
        ORCHESTRATION_ROLE_STOP_TIMEOUT.as_secs()
    )
}

/// PRD #1223 U4 — close a whole orchestration on the deck `deck_id` names:
/// [`stop_roles_concurrently`] over every role the webview listed, then detach
/// each confirmed role's terminal.
///
/// The deck is resolved once, as [`stop_agent_action`] resolves it, and
/// returned beside the outcome whenever it resolved — including when a stop
/// was not confirmed — so the caller can refresh THAT deck either way: some
/// roles may have stopped.
///
/// A role whose stop was refused or not answered within the bound is named, as
/// data, in the [`LaunchFailure`] — the same shape a launch's rollback reports,
/// so the webview shows it with the same cleanup warning.
///
/// [`StopHow::keep_worktree`] (issue #1958) keeps the orchestration's dispatched
/// worktree: it goes on every role's stop. A deck whose capabilities say it
/// cannot keep is refused before ANY role is stopped. Each stop also checks the
/// capability on its own connection, which is bound to the process that listed
/// its role, so a role's stop is never sent to a successor process. The
/// fan-out is concurrent, so if the deck is replaced partway through, roles
/// already stopped on the old process stay stopped.
#[cfg(all(test, unix))]
async fn stop_orchestration_action(
    state: &DesktopState,
    deck_id: &str,
    roles: &[crate::dto::StopOrchestrationRole],
    how: StopHow,
) -> (Option<crate::dto::DeckScope>, Result<(), LaunchFailure>) {
    stop_orchestration_action_each(state, deck_id, roles, how.keep_worktree, &|_| how).await
}

/// [`stop_orchestration_action`], each role stopped as `how` says for its
/// agent id, every one keeping the worktree when `keep_worktree` says so.
async fn stop_orchestration_action_each(
    state: &DesktopState,
    deck_id: &str,
    roles: &[crate::dto::StopOrchestrationRole],
    keep_worktree: bool,
    how: &(dyn Fn(&str) -> StopHow + Sync),
) -> (Option<crate::dto::DeckScope>, Result<(), LaunchFailure>) {
    if roles.is_empty() {
        return (
            None,
            Err("an orchestration close names no role to stop"
                .to_string()
                .into()),
        );
    }
    for role in roles {
        if let Err(error) = validate_agent_id(&role.agent_id) {
            return (None, Err(error.into()));
        }
    }
    let scope = match crate::dto::DeckScope::resolve(Some(deck_id)) {
        Ok(scope) => scope,
        Err(error) => return (None, Err(error.into())),
    };
    let daemon = match state.daemon.trusted(scope.endpoint()).await {
        Ok(daemon) => daemon,
        Err(error) => return (Some(scope), Err(error.into())),
    };
    if let Err(error) = daemon.require_compatible() {
        return (Some(scope), Err(error.into()));
    }
    // Bounded like the role stops below (PR #2268 review): with the capability
    // cache cleared, this is a fresh `Hello`, and a daemon that accepts the
    // connection but never answers it would otherwise hold the close forever.
    // A timeout refuses the close before any role is stopped. A transport
    // error is left to the role stops, which each check on their own bounded
    // connection.
    if keep_worktree {
        let refusal = match tokio::time::timeout(
            ORCHESTRATION_ROLE_STOP_TIMEOUT,
            daemon.client.capabilities(),
        )
        .await
        {
            Ok(Ok(capabilities)) if !capabilities.supports_keep_worktree() => {
                Some(dot_agent_deck::daemon_client::KEEP_WORKTREE_UNSUPPORTED.to_string())
            }
            Ok(_) => None,
            Err(_) => Some(keep_capability_unanswered_message()),
        };
        if let Some(refusal) = refusal {
            return (Some(scope), Err(refusal.into()));
        }
    }
    // PRD #1666 part 2 (G-fix4): each stop bound to the daemon process that
    // listed its role, so a role listed before a restart is not stopped on a
    // successor that numbered an unrelated agent the same.
    let clients: Vec<DaemonClient> = roles
        .iter()
        .map(|role| daemon.client.bound_to(role.incarnation.clone()))
        .collect();
    let started: Vec<StartedRole> = roles
        .iter()
        .map(|role| StartedRole {
            agent_id: role.agent_id.clone(),
            role: role.name.clone(),
        })
        .collect();
    let stops: Vec<(&DaemonClient, &StartedRole)> = clients.iter().zip(&started).collect();
    let outcomes = stop_roles_each(&stops, &|role: &StartedRole| how(&role.agent_id)).await;
    let mut unconfirmed = Vec::new();
    // PRD #2662 M5b (Qodo, PR #2732): the roles refused for unsaved work, by
    // agent id, apart from those whose stop failed otherwise, so one failure
    // of another kind does not hide the question about the work.
    let mut unsaved_work = Vec::new();
    for ((role, listed), outcome) in started.iter().zip(roles).zip(outcomes) {
        match outcome {
            // A refused or unanswered stop leaves its terminal alone, as
            // `stop_agent_action` does: the agent may still be running.
            Some(stop) => match unsaved_work_in(&stop.reason) {
                Some(lost) => unsaved_work.push((role.agent_id.clone(), lost.to_string())),
                None => unconfirmed.push(stop),
            },
            None => {
                terminal::detach_agent_on(
                    state,
                    &scope.identity(),
                    &role.agent_id,
                    &listed.incarnation,
                )
                .await
            }
        }
    }
    if unconfirmed.is_empty() && unsaved_work.is_empty() {
        return (Some(scope), Ok(()));
    }
    let message = format!(
        "could not confirm stop for {} of {} role(s): {}",
        unconfirmed.len(),
        started.len(),
        unconfirmed
            .iter()
            .map(|stop| format!("{} ({})", safe_message(&stop.role), stop.reason))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let also_failed = (!unconfirmed.is_empty()).then(|| message.clone());
    (
        Some(scope),
        Err(LaunchFailure {
            unsaved_work,
            also_failed,
            message,
            unconfirmed_stops: unconfirmed.into_iter().map(|stop| stop.role).collect(),
        }),
    )
}

/// What the webview asked a [`DesktopAction::StartAgent`] to spawn, minus the
/// deck. Grouped so [`start_agent_action`] takes the deck and the request as
/// two arguments rather than seven.
struct StartAgentRequest {
    command: Option<String>,
    cwd: Option<String>,
    display_name: Option<String>,
    rows: Option<u16>,
    cols: Option<u16>,
    /// PRD #1223 M7: `Some` starts an authoring agent — see
    /// [`start_agent_action`]'s authoring section.
    authoring_kind: Option<AuthoringKind>,
    /// PRD #2662 M2: where the agent runs; `None` is local.
    runs_in: Option<dot_agent_deck::daemon_protocol::RunsIn>,
}

/// What an authoring start aimed at a deck without the `authoring-kind`
/// capability answers (PRD #1223 M7). An `Err`, so the dialog shows it inline
/// and stays open: the deck is fine, it simply cannot compose the seed.
fn authoring_unsupported_message(kind: AuthoringKind) -> String {
    format!(
        "This daemon cannot start a `{}` agent: it predates daemon-composed authoring seeds, and \
         would start a plain agent with no seed. Nothing was started. Create it from the TUI on \
         that daemon's host, or upgrade the daemon.",
        kind.as_str()
    )
}

/// A start the target deck accepted.
struct StartedAgent {
    /// The id the target daemon minted. Unique only within that daemon, so it
    /// means nothing without [`Self::scope`]'s deck beside it.
    agent_id: String,
    /// The deck the agent was started on — captured once, before the first
    /// await, and the only deck any later step of the action may name.
    scope: crate::dto::DeckScope,
    /// The daemon process that answered the start (PRD #1666 part 2, G-fix7):
    /// [`Self::agent_id`] names an agent of that process only.
    incarnation: Incarnation,
}

/// Start one plain agent on the deck `deck_id` names (PRD #1223 M3).
///
/// # The deck comes from the request, never from the selection
///
/// This was the `StartAgent` arm reaching its daemon through `trusted_daemon()`,
/// which resolves the applied selection — and `Selection::All` resolves to the
/// local deck (#1083). The overview shows every deck at once, so it is exactly
/// the screen where "the selected deck" is least likely to be the one the user
/// meant. [`crate::dto::DeckScope::resolve`] is PRD #1105's answer for terminal
/// attach and it is the same answer here: the id is matched against the
/// observed set, so an id this app is not observing — a deck that disconnected
/// or was removed mid-flow, or a forged one — is refused with that function's
/// error and nothing is started anywhere. There is no retargeting and no
/// fallback to the selection, because a fallback would turn a stale id into a
/// silent spawn on whichever deck is in force.
///
/// # Split out for the reason [`stop_agent_action`] is
///
/// Everything here is testable and the emit around it is not, so a test can
/// drive it against two real daemons with the selection on All Decks.
///
/// # An authoring agent (PRD #1223 M7)
///
/// With `authoring_kind` set, the start goes through
/// [`DaemonClient::start_authoring_agent`], which withholds the field from a
/// deck that does not advertise it — an older deck would drop it and start a
/// plain agent with no seed — so such a deck answers
/// [`authoring_unsupported_message`] and nothing is sent. Every other part of
/// the start is the plain one: the same deck capture, the same minted
/// `DOT_AGENT_DECK_PANE_ID` (which the deck requires here, because the seed is
/// delivered to that pane), and the same last-command record.
///
/// # The last command (PRD #1223 M4, issue #1540)
///
/// Both starts go through the client's form-start methods, which mark the
/// start as one from the New agent form for a deck that keeps the last command
/// itself; that deck records it once it has accepted the start. Against a deck
/// that does not ([`LastCommandKeeper::Client`]), this app keeps it in memory
/// per deck instead ([`DesktopState::remember_last_command`]), and only after
/// the start was accepted. A refused start records nothing anywhere.
///
/// The command must already be resolved. A blank one means the deck's default
/// shell, which cannot act on a seed, so the dialog resolves it the way the
/// TUI's `resolve_authoring_command` does and this refuses one that arrives
/// blank rather than resolving it a second, divergent way. A `cwd` is required
/// for the deck's reason: the seed names the directory the agent works in.
///
/// # A named directory must be absolute (PRD #1223 audit D2)
///
/// [`validate_start_fields`] checks a `cwd`'s bytes and length, not its shape,
/// so a relative `repo` would start an agent relative to wherever that deck's
/// daemon was spawned from. The dialog now only sends a path a deck listed
/// (PRD #1223 U1 removed the typed path), but this is the action boundary, so
/// a present `cwd` still gets the string-shape check [`list_directories_on`]
/// gives a path,
/// [`validate_pasted_project_path`], before any deck is asked. An absent one
/// stays allowed: that is the deck's default-directory start.
async fn start_agent_action(
    state: &DesktopState,
    deck_id: &str,
    request: StartAgentRequest,
) -> Result<StartedAgent, String> {
    let StartAgentRequest {
        command,
        cwd,
        display_name,
        rows,
        cols,
        authoring_kind,
        runs_in,
    } = request;
    let runs_in = runs_in.unwrap_or_default();
    if runs_in == dot_agent_deck::daemon_protocol::RunsIn::Substrate && authoring_kind.is_some() {
        return Err(dot_agent_deck::substrate::placement::NOT_FOR_MODES.to_string());
    }
    let (rows, cols) = validate_start_fields(
        command.as_deref(),
        cwd.as_deref(),
        display_name.as_deref(),
        rows.unwrap_or(24),
        cols.unwrap_or(80),
    )?;
    if let Some(cwd) = cwd.as_deref() {
        validate_pasted_project_path(cwd)?;
    }
    if let Some(kind) = authoring_kind {
        if command.is_none() {
            return Err(format!(
                "a `{}` agent needs a command that starts an agent; an empty one would start the daemon's default shell",
                kind.as_str()
            ));
        }
        if cwd.is_none() {
            return Err(format!(
                "a `{}` agent needs a directory for its seed to name",
                kind.as_str()
            ));
        }
    }
    // ONE capture, before the first await (issue #1116).
    let scope = crate::dto::DeckScope::resolve(Some(deck_id))?;
    let agent_type = AgentType::from_command(command.as_deref());
    let pane_id = mint_desktop_pane_id();
    // Kept for the per-deck last command (PRD #1223 M4), recorded only once the
    // deck has accepted the start — a refused start leaves the value it had.
    // An authoring start records too, as the TUI's `record_candidate` does for
    // every form-submitted command. Recorded here only for a deck that does not
    // keep it itself (issue #1540).
    let requested_command = command.clone();
    let options = StartAgentOptions {
        command,
        cwd,
        display_name,
        rows,
        cols,
        env: vec![(DOT_AGENT_DECK_PANE_ID.into(), pane_id)],
        agent_type,
        ..Default::default()
    };
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    // PRD #1223 audit F4: bounded like every role start, so the New agent
    // dialog — which cannot be closed while a start is in flight (audit F5) —
    // always gets an answer.
    let started = match authoring_kind {
        None => match bounded_plain_start(daemon.client.start_placed_form_agent(options, runs_in))
            .await?
        {
            GatedQuery::Answered(started) => started,
            GatedQuery::Unsupported => {
                return Err(dot_agent_deck::substrate::placement::DAEMON_CANNOT.to_string());
            }
        },
        Some(kind) => {
            match bounded_plain_start(daemon.client.start_form_authoring_agent(options, kind))
                .await?
            {
                GatedQuery::Answered(started) => started,
                GatedQuery::Unsupported => return Err(authoring_unsupported_message(kind)),
            }
        }
    };
    if started.last_command == LastCommandKeeper::Client
        && let Some(command) = requested_command.as_deref()
    {
        state.remember_last_command(&scope.identity(), command);
    }
    Ok(StartedAgent {
        agent_id: started.agent_id,
        scope,
        incarnation: started.incarnation,
    })
}

/// One plain or authoring start under [`ORCHESTRATION_ROLE_START_TIMEOUT`] (PRD #1223
/// audit F4). The elapsed case says what it is: the deck may still start the
/// agent, so the user is told to look before starting a second one.
async fn bounded_plain_start<T, E: std::fmt::Display>(
    start: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T, String> {
    match tokio::time::timeout(ORCHESTRATION_ROLE_START_TIMEOUT, start).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(safe_message(error.to_string())),
        Err(_) => Err(format!(
            "the daemon did not answer the start within {}s; the agent may still appear, so check \
             the daemon before starting it again",
            ORCHESTRATION_ROLE_START_TIMEOUT.as_secs()
        )),
    }
}

/// The fields of [`DesktopAction::StartOrchestration`] after its deck id.
struct StartOrchestrationRequest {
    path: String,
    orchestration: String,
    display_title: Option<String>,
    config_revision: Option<String>,
    rows: Option<u16>,
    cols: Option<u16>,
}

/// An orchestration launch the target deck accepted.
struct StartedOrchestration {
    /// The start role's agent — the pane the dialog opens.
    start_agent_id: String,
    /// Every role's agent, in the order they were started.
    agent_ids: Vec<String>,
    /// The deck, captured once before the first await.
    scope: crate::dto::DeckScope,
    /// The daemon process the launch was bound to (PRD #1666 part 2, G-fix7),
    /// which minted every id above.
    incarnation: Incarnation,
}

/// Launch one of a project's orchestrations on the deck `deck_id` names, the
/// TUI's way (PRD #1223 M6): prepare with **no task**, then start every role
/// with the command its config gives it, on that deck.
///
/// # The deck comes from the request
///
/// For [`start_agent_action`]'s reason and through the same
/// [`crate::dto::DeckScope::resolve`] capture: the preparation, every role start
/// and the coordinator delivery all go to the one deck the dialog chose, and an
/// id this app no longer observes is refused before anything is asked.
///
/// # Before preparing
///
/// A deck that cannot start a role with its configured command, or that
/// predates on-demand orchestrations (issue #929), is refused before
/// `prepare-orchestration` — see [`orchestration_launch_unavailable`] — so it
/// is not asked to publish a coordinator context nothing will read.
async fn start_orchestration_action(
    state: &DesktopState,
    deck_id: &str,
    request: StartOrchestrationRequest,
) -> Result<StartedOrchestration, DesktopActionError> {
    let request = validate_orchestration_start(request)?;
    // ONE capture, before the first await (issue #1116).
    let scope = crate::dto::DeckScope::resolve(Some(deck_id))?;
    start_orchestration_on(state, scope, request).await
}

/// A [`StartOrchestrationRequest`] whose fields have passed the shape checks
/// in [`validate_orchestration_start`].
struct ValidatedOrchestrationStart {
    path: String,
    orchestration: String,
    display_title: Option<String>,
    config_revision: Option<String>,
    rows: u16,
    cols: u16,
}

/// The New agent launch's shape checks, run before any deck is contacted.
fn validate_orchestration_start(
    request: StartOrchestrationRequest,
) -> Result<ValidatedOrchestrationStart, DesktopActionError> {
    let StartOrchestrationRequest {
        path,
        orchestration,
        display_title,
        config_revision,
        rows,
        cols,
    } = request;
    validate_pasted_project_path(&path)?;
    if !is_valid_display_name(&orchestration) {
        return Err(
            "orchestration name is invalid, oversized, empty, or contains control characters"
                .into(),
        );
    }
    if let Some(title) = display_title.as_deref()
        && !is_valid_display_name(title)
    {
        return Err("the run name is invalid, oversized, or contains control characters".into());
    }
    let (rows, cols) = validate_dimensions(rows.unwrap_or(32), cols.unwrap_or(120))?;
    Ok(ValidatedOrchestrationStart {
        path,
        orchestration,
        display_title,
        config_revision,
        rows,
        cols,
    })
}

/// The launch after its deck is captured: prepare with no task, then
/// start every role with the command its project config gives it, on the
/// deck `scope` names.
async fn start_orchestration_on(
    state: &DesktopState,
    scope: crate::dto::DeckScope,
    request: ValidatedOrchestrationStart,
) -> Result<StartedOrchestration, DesktopActionError> {
    let ValidatedOrchestrationStart {
        path,
        orchestration,
        display_title,
        config_revision,
        rows,
        cols,
    } = request;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    if let Some(reason) = orchestration_launch_unavailable(&daemon).await? {
        return Err(reason.into());
    }
    // A deck that offers the project verbs but withholds the prepare verb
    // because its platform cannot publish the context safely: said in the
    // deck's own `unsupported-platform` words rather than the generic
    // capability sentence.
    ensure_daemon_can_prepare(daemon.client.cached_capabilities().as_ref())?;
    ensure_one_orchestration_of_that_name(&daemon, &path, &orchestration).await?;
    let launch_client = bind_launch(&daemon.client).await?;
    // PRD #2662 M3 (re-audit H1): before anything is prepared or started, on
    // the capabilities the launch's own handshake just read.
    let capabilities = crate::daemon_bridge::bounded_reply(
        "the capability handshake",
        launch_client.capabilities(),
    )
    .await?;
    // PRD #2662 M3 (re-audit H1): refuse before anything is prepared when
    // this daemon cannot say where the roles run (`substrate/placement/009`).
    if let Some(why) = dot_agent_deck::daemon_client::launch_placement_refusal(&capabilities) {
        return Err(why.to_string().into());
    }
    let prepared = prepare_orchestration_launch(
        &launch_client,
        &orchestration,
        &path,
        config_revision.as_deref(),
    )
    .await?;
    // Issue #929: the preparation says whether this is an on-demand
    // orchestration, and only a daemon that starts its workers on delegate may
    // open one. Asked of the handshake the launch client holds, before any
    // role starts.
    if let Err(error) = launch_client
        .capabilities()
        .await
        .and_then(|capabilities| capabilities.require_on_demand_orchestration(prepared.on_demand))
    {
        return Err(safe_message(match error {
            ClientError::Server(message) => message,
            other => other.to_string(),
        })
        .into());
    }
    let launched = launch_configured_orchestration(
        &launch_client,
        &orchestration,
        display_title.as_deref(),
        &prepared,
        rows,
        cols,
        &mint_orchestration_id(),
    )
    .await
    .map_err(|failure| DesktopActionError::launch(failure.message, failure.unconfirmed_stops))?;
    Ok(StartedOrchestration {
        start_agent_id: launched.start_agent_id,
        agent_ids: launched.agent_ids,
        scope,
        incarnation: launched.incarnation,
    })
}

/// The dialog's reason for a namesake orchestration, in the crate (PRD #1223
/// audit V4) — the same sentence `ambiguousOrchestrationReason` builds in
/// `desktop/src/lib/newAgent.ts`, plus what an action has to say that a
/// disabled chip does not.
fn ambiguous_orchestration_refusal(orchestration: &str) -> String {
    format!(
        "This project defines more than one orchestration named {}; rename one to launch it here. \
         Nothing was started.",
        safe_message(orchestration)
    )
}

/// Issue #1233 item 4: whether `client`'s deck advertised
/// [`dot_agent_deck::daemon_protocol::CAP_PREPARE_DEADLINE`] on the handshake
/// this client holds.
///
/// Read from the cached handshake, so the residual is the usual one: a cached
/// set that outlived a daemon replaced by an older build bounds a preparation
/// that deck does not bound itself, until the next handshake. The concrete
/// consequence is the pre-#1233 hazard for exactly that pairing: the desktop
/// gives up at its own timeout while the older deck keeps preparing, the user
/// retries, and the abandoned preparation — which that deck neither withdraws
/// nor stops — can still publish afterwards over the retry's context at the
/// fixed `orchestrator-context.md` that an older deck writes every launch to,
/// so the retry's coordinator can read the abandoned launch's brief. Accepted
/// (PR #1407 review): it needs the daemon replaced by an older build
/// mid-session, and against an older deck the shared path is already that
/// deck's behaviour.
fn daemon_bounds_preparation(client: &DaemonClient) -> bool {
    client.cached_capabilities().is_some_and(|capabilities| {
        capabilities.supports(dot_agent_deck::daemon_protocol::CAP_PREPARE_DEADLINE)
    })
}

/// A refused `PrepareOrchestration`, as the dialog reports it.
///
/// Issue #1233: a deck on #1233 or later refuses an ambiguous name itself, with
/// `ambiguous-orchestration`, which reaches here when the preflight below did
/// not see the duplicate — the config was edited between the two reads. That
/// refusal gets the preflight's own sentence, so the user reads one message for
/// one outcome whichever side caught it. Every other refusal is the deck's text.
fn prepare_refusal_message(error: &ClientError, orchestration: &str) -> String {
    match error {
        ClientError::Server(message)
            if message.starts_with(&format!(
                "{}:",
                dot_agent_deck::daemon_protocol::PROJECT_ERR_AMBIGUOUS_ORCHESTRATION
            )) =>
        {
            ambiguous_orchestration_refusal(orchestration)
        }
        other => safe_message(other.to_string()),
    }
}

/// PRD #1223 audit V4: refuse a launch whose orchestration name names MORE
/// than one of the project's orchestrations on that deck.
///
/// A deck older than issue #1233 prepares the FIRST role-bearing definition
/// with the name, so launching a namesake there would run the other
/// definition's roles and commands under the name the user chose. Config
/// validation only warns about the duplicate, and the name is all the wire
/// carries.
///
/// The dialog already shows namesakes as disabled chips and never submits one
/// (audit F2), but that is presentation: this is the boundary every caller
/// crosses — the main webview's own action, a frontend regression, a fixture
/// caller — so the invariant is checked where the launch is decided.
///
/// **Kept now that the deck refuses too (issue #1233).** A #1233 deck refuses
/// an ambiguous name at the step that publishes, with
/// `ambiguous-orchestration` ([`prepare_refusal_message`]), and that closes the
/// window between this read and the preparation. This check is still what
/// protects a launch against an **older** deck, which takes the first match; it
/// also answers before anything is prepared at all.
///
/// A name the project defines NO orchestration under is deliberately left to
/// the deck: its `PrepareOrchestration` refuses that before it composes or publishes
/// anything, in its own words and with its own stable code, so refusing it here
/// would only be a second copy of that sentence in a crate that is not allowed
/// to resolve projects itself (`xtask/linkage-check` rule 12). The roleless
/// entries the daemon's lookup skips are not in this listing either — the
/// resolve projection drops them — so the two count the same definitions.
async fn ensure_one_orchestration_of_that_name(
    daemon: &crate::daemon_bridge::TrustedDaemon,
    path: &str,
    orchestration: &str,
) -> Result<(), DesktopActionError> {
    // Bounded (PRD #1223 audit W3), unlike the preparation below. The reason
    // that one is not — dropping the future cannot stop the publish it has
    // already started — does not apply to a read: `ResolveProject` writes
    // nothing and is idempotent, so a deck that takes the connection and never
    // answers costs this and the launch fails rather than holding the dialog's
    // **Starting…** open for as long as the peer holds the socket. Its sibling
    // check, `orchestration_launch_unavailable`, already bounds its handshake.
    let project =
        crate::daemon_bridge::bounded_reply("ResolveProject", daemon.client.resolve_project(path))
            .await?;
    let defined = project
        .orchestrations
        .iter()
        .filter(|candidate| candidate.name == orchestration)
        .count();
    if defined > 1 {
        return Err(ambiguous_orchestration_refusal(orchestration).into());
    }
    Ok(())
}

/// The target deck's snapshot after a start, for the direct refresh that
/// follows it (PRD #1223 M3) — `None` when the fleet moved while it was taken.
///
/// # Why the action refreshes the target and not only the selected deck
///
/// Every `DesktopAction` tails `refresh_and_emit`, which snapshots the
/// **selected** deck. A start on another deck would then appear only when that
/// deck's watcher next re-fetched, and the daemon's `StartAgent` handler
/// broadcasts nothing, so for an agent with no hooks that is the five-second
/// reconcile.
///
/// # Checked on both sides of the await
///
/// Before, so a deck that left the fleet since the start is not re-handshaken
/// for a snapshot nobody will show. After, because this is a publication: a
/// snapshot emitted for a deck that left while it was being taken would put
/// that deck's group back on an overview that has just pruned it. The start
/// itself is not undone either way — the agent is running, and saying
/// otherwise would be worse than the watcher showing it late.
async fn target_deck_snapshot(
    links: &DaemonLinks,
    scope: &crate::dto::DeckScope,
) -> Option<DesktopSnapshot> {
    scope.revalidate().ok()?;
    let snapshot = snapshot_with(scope.endpoint(), links, None).await;
    scope.revalidate().ok()?;
    Some(snapshot)
}

/// Put the newest saved deck list into force, one pass at a time (issue
/// #1620), reporting whether the deck moved — `None` when there was nothing
/// newer than what is already in force.
///
/// `applied` is the guard [`crate::selection_saves::SavedSelections::in_order`]
/// hands out, held by the caller so the watchers it starts afterwards follow
/// the same order. Each pass applies the newest published settings, not the
/// ones the calling save wrote, so a save that reaches here after a newer one
/// can never put its older deck list back. A pass that a newer save overtakes
/// stops before the rest of its teardown, and the loop applies the newer list.
/// The module docs have the race this closes.
async fn retarget_to_published(state: &DesktopState, applied: &mut u64) -> Option<bool> {
    let saves = &state.saved_selections;
    let mut moved = None;
    while let Some((ticket, settings)) = saves.newer_than(*applied) {
        let pass = retarget_selection_unless(state, &settings, || saves.superseded(ticket)).await;
        moved = Some(moved.unwrap_or(false) || pass.moved);
        if !pass.superseded {
            *applied = ticket;
        }
    }
    moved
}

/// One pass of [`retarget_selection_unless`].
struct RetargetPass {
    /// The resolved deck changed. Reported even by a pass that stopped early,
    /// because it had already put the new selection into force.
    moved: bool,
    /// A newer save was published while this pass ran, so it stopped before
    /// the rest of its teardown, which read a deck list no longer current.
    superseded: bool,
}

/// [`retarget_selection_unless`] for a pass nothing can overtake — the tests'
/// way to put one document into force without publishing it.
#[cfg(test)]
async fn retarget_selection(state: &DesktopState, settings: &DesktopSettings) -> bool {
    retarget_selection_unless(state, settings, || false)
        .await
        .moved
}

/// [`apply_selection`] minus the order and the emit, reporting whether the deck
/// moved.
///
/// Split out because everything above the emit is testable and the emit is not —
/// it needs an `AppHandle`, which means a running Tauri app. The one thing worth
/// pinning here is exactly the thing a running app makes hard to observe: that an
/// ordinary settings save does **not** take the switch path.
///
/// `superseded` is asked before each terminal is detached, and once more under
/// the tunnel map's lock before the transports are released; a pass that a
/// newer save overtook stops there, so it does not tear down what the newer
/// list keeps (issue #1620). Once the transports are released, the watchers of
/// the same decks are ended too, so the two never disagree.
async fn retarget_selection_unless(
    state: &DesktopState,
    settings: &DesktopSettings,
    superseded: impl Fn() -> bool,
) -> RetargetPass {
    let previous = crate::dto::selected_endpoint().identity();
    let deck = crate::dto::apply_settings_selection(settings);
    let key = deck.endpoint.identity();
    let moved = selection_moved(&previous, &key);
    // The selection is already in force, so the watchers hear of a move even
    // from a pass that stops early.
    let stop = || {
        if moved {
            state.selection_changed();
        }
        RetargetPass {
            moved,
            superseded: true,
        }
    };
    let observed = observed_keys(settings);
    // PRD #1105 — the sessions on decks that LEFT the observed set, and no
    // others. This was `detach_all` gated on `moved`; see
    // `terminal::detach_decks_outside` for why a selection move is no longer a
    // reason to tear a terminal down, and why this one is not gated.
    //
    // Before the tunnels are released, so a DETACH frame still has a transport.
    terminal::detach_decks_outside(state, &observed, &superseded).await;
    state.daemon.invalidate_all().await;
    // Asked again under the tunnel map's lock, so a save published while this
    // waits for it is still seen.
    if !state.tunnels.retain_unless(&observed, &superseded).await {
        return stop();
    }
    // Not asked again here: the transports just released and the watchers
    // ended below come from one deck list, so a newer pass that keeps one of
    // those decks finds neither — its watcher is started again after the pass,
    // and its transport is opened again on first use.
    //
    // PRD #742 M3: the watcher half of the same teardown, and the natural
    // sibling of the `retain` above it — a deck that left the observed set must
    // stop being watched as well as stop holding a transport, or it goes on
    // emitting records into a view that no longer has a group for them.
    //
    // The STARTING half is not here, and cannot be: spawning a watcher needs an
    // `AppHandle`, which is exactly what this function is split out to be
    // without. `apply_selection` does it one line up the stack.
    state.retain_watchers(&observed);
    if moved {
        state.selection_changed();
    }
    RetargetPass {
        moved,
        superseded: false,
    }
}

/// Every deck key the app must keep a transport for under `settings` — PRD
/// #742 M2's live set.
///
/// # Why this is not gated on the deck having moved, and never was
///
/// The switch half of [`apply_selection`] is gated because it is *destructive
/// to something a user can see* — it detaches every terminal — so it has to be
/// told apart from a colour-scheme save. `retain` needs no such gate, and the
/// reason survives the widening from one deck to N: the set is **derived from
/// the document**, so a save that changed no deck produces a byte-identical set
/// and `retain` removes nothing. It was already running unconditionally for
/// that reason and it still does.
///
/// # What "the deck actually moved" becomes for a set
///
/// It does not become anything, and that is the design decision rather than an
/// omission. The three things [`selection_moved`] gates — the detach, the
/// watcher's re-subscribe, and `apply_selection`'s emit — are all about the
/// **one** deck the deck screen and its terminals talk to, which PRD #742
/// DECISION 1 keeps single-deck. So they keep comparing `resolve()`'s resolved
/// key, unchanged and for the reasons [`selection_moved`] already gives.
///
/// The set-level events are real but land on a different consumer. A set that
/// **gained** a member needs a watcher started (PRD #742 M3); a set whose
/// existing member **changed address** needs the old address's transport torn
/// down *and* that member's watcher restarted; a set that **lost** a member
/// needs only the teardown. `retain` over this set already answers the last
/// two halves of that — an edited address is a different [`dot_agent_deck::daemon_client::EndpointIdentity`],
/// so the old one is simply no longer named — and it answers them without
/// knowing which event it was, because a set difference is all a teardown
/// needs. **Starting** a watcher is the half a set difference cannot be read
/// backwards from, and it is M3's to build; deriving it here, with nothing to
/// consume it, would be inventing the signal before its consumer.
///
/// # The resolved deck is always in here
///
/// [`crate::settings::DesktopSettings::connectable_endpoints`] guarantees it by
/// construction, and this is where it is load-bearing: were it not, an ordinary
/// theme save would release the transport under the deck screen's own terminals.
///
/// # A deck with no address is deliberately NOT in here
///
/// PRD #742 M12 split the display set off from this one. A configured row with
/// no socket path is a member of the fleet the overview renders and is not a
/// member of this set, because there is no address to keep a transport for —
/// a watcher for it would spin against an endpoint that cannot exist, and
/// `retain` would be asked to tear down something that was never built. The
/// display side is [`crate::dto::observed_fleet`].
fn observed_keys(
    settings: &DesktopSettings,
) -> std::collections::HashSet<dot_agent_deck::daemon_client::EndpointIdentity> {
    settings
        .connectable_endpoints()
        .iter()
        .map(dot_agent_deck::daemon_client::Endpoint::identity)
        .collect()
}

/// Whether a save changed which deck the app is talking to.
///
/// Compared by [`dot_agent_deck::daemon_client::EndpointIdentity`] — the key
/// both `DaemonLinks` and `EndpointTunnels` are indexed by — rather than by the
/// stored `Selection` token, and the difference is load-bearing in both
/// directions. **Editing the selected deck's address moves the deck without
/// moving the token**, and that has to count: the tunnel, the link and every
/// terminal on it belong to the old address. And a *resolved* key is what the
/// app is actually talking to, so a selection that falls back to the local deck
/// — a row that is gone, a row with no socket path yet — compares as local,
/// which is what it is.
///
/// The converse is the case this exists for: editing a deck the user is **not**
/// on, or changing a theme, leaves the key identical and takes no switch path.
///
/// It compared `Endpoint::describe()` until PRD #741's Greptile P1 review: that
/// string omits the remote socket path, the identity file and the jump host, so
/// editing any of the three on the selected deck moved the deck without moving
/// the comparison — no detach, no tunnel teardown, and the held link stayed
/// pointed at the old route. The identity type is what closes it here and in
/// the two maps at once.
fn selection_moved(
    previous: &dot_agent_deck::daemon_client::EndpointIdentity,
    next: &dot_agent_deck::daemon_client::EndpointIdentity,
) -> bool {
    previous != next
}

/// Test one endpoint end to end and report a **named state** (PRD #741 M10).
///
/// A standalone command rather than a `DesktopAction`, for the same reason the
/// settings commands are: every `DesktopAction` ends in `refresh_and_emit`, so
/// routing this through one would make testing a deck the app is *not* talking
/// to cost a `ListAgents` round trip against the deck it is, and return the
/// answer inside a snapshot that has nowhere to put it.
///
/// It takes the document from the webview rather than re-reading the file,
/// because the row a user is testing is usually one they have just typed and
/// the panel saves optimistically — reading the disk would test the previous
/// value. The document is the same validated `DesktopSettings` the save path
/// takes, so nothing unvalidated reaches ssh.
///
/// **It writes nothing.** A discovered socket path comes back in the report and
/// the panel puts it in the row; see `endpoint_test`'s module docs for why the
/// write-back is not made here.
#[tauri::command]
async fn desktop_test_endpoint(
    webview: Webview,
    state: State<'_, DesktopState>,
    settings: DesktopSettings,
    selection: String,
) -> Result<crate::endpoint_test::EndpointTestReport, String> {
    ensure_main_webview(&webview)?;
    if selection.len() > crate::settings::MAX_ENDPOINT_ID_BYTES {
        return Err(format!(
            "an endpoint id is at most {} bytes",
            crate::settings::MAX_ENDPOINT_ID_BYTES
        ));
    }
    Ok(crate::endpoint_test::test_endpoint(&settings, &selection, &state.tunnels).await)
}

/// Apply a zoom level to the main webview (PRD #744).
///
/// # Why this is a command rather than `getCurrentWebview().setZoom()`
///
/// The frontend route needs the `core:webview:allow-set-webview-zoom`
/// permission, which `core:default` does **not** include — its webview default
/// set is `allow-get-all-webviews`, `allow-webview-position`,
/// `allow-webview-size` and `allow-internal-toggle-devtools`. Broadening the
/// webview's own core surface to reach a call we can make ourselves would be
/// strictly more privilege for no gain. This also keeps the zoom behind the
/// `DeckBridge` seam like every other bridge call, so fixture mode no-ops
/// structurally rather than by a check.
///
/// # It does not persist anything
///
/// Applying and storing are separate on purpose: the webview is told here, and
/// the level is written by [`desktop_set_settings`] behind a coalescer, because
/// a held key would otherwise rewrite `desktop.toml` once per repeat. The
/// launch-time apply in [`run`] reads the stored level and calls the same
/// `set_zoom`.
///
/// The level is snapped to the ladder before it is applied, so a webview
/// sending an arbitrary float cannot drive the window to 40x — the same
/// `ZoomLevel::snap` the document uses, so the two paths cannot disagree about
/// what a level means.
#[tauri::command]
async fn desktop_set_zoom(webview: Webview, level: f64) -> Result<f64, String> {
    ensure_main_webview(&webview)?;
    let snapped = settings::ZoomLevel::snap(level);
    apply_zoom(&webview, snapped);
    Ok(snapped.as_f64())
}

/// Push a level at a webview, logging rather than propagating a failure.
///
/// Shared by the command above and the launch-time apply, so there is one call
/// site for `set_zoom` and not two that could drift. A failure is not worth
/// failing either caller over: the command's caller has already applied the
/// level optimistically in the UI, and a launch that refuses to start because a
/// zoom could not be set would be a far worse bug than a window at 100%.
fn apply_zoom(webview: &Webview, level: settings::ZoomLevel) {
    if let Err(error) = webview.set_zoom(level.as_f64()) {
        eprintln!("dot-agent-deck-desktop: could not set webview zoom: {error}");
    }
}

/// PRD #1487 M5: upgrade the daemon of the deck `deck_id` names — the
/// dashboard card's **Upgrade** on a remote deck, and
/// **Replace daemon** on the local one.
///
/// Both run the root crate's one procedure,
/// [`dot_agent_deck::daemon_upgrade::upgrade_daemon`]; what differs is only
/// what it runs with. A remote deck installs the app's version over SSH and
/// restarts onto it through the freshly installed binary; the local deck
/// installs nothing, and the app starts its own bundled build once the old
/// daemon has gone (D10). The live-agent question is the daemon's and is
/// asked through `desktop://upgrade-decision`, answered by
/// [`desktop_upgrade_decide`].
///
/// Resolves with the outcome — including "installed, not restarted" and
/// "failed while …", which are answers rather than errors. Rejects only when
/// the upgrade could not start: a deck this app is not observing, a remote
/// deck missing from the deck list, or a second press while one is running.
///
/// `attempt_id` is the webview's own id for this call, chosen before it is
/// made: every event the run emits carries it, so the caller's listeners hear
/// this run and no other — a second call refused here never hears the first
/// run's question (PRD #1487, Qodo 4208054166).
#[tauri::command]
async fn desktop_upgrade_daemon(
    app: AppHandle,
    webview: Webview,
    state: State<'_, DesktopState>,
    upgrades: State<'_, upgrade::UpgradeState>,
    deck_id: String,
    attempt_id: String,
) -> Result<upgrade::UpgradeOutcomeDto, String> {
    use dot_agent_deck::daemon_upgrade::UpgradeOutcome;
    use dot_agent_deck::daemon_upgrade::{
        NoInstall, SshInstaller, UpgradePlan, WireDaemonPort, upgrade_daemon, upgrade_ssh_executor,
    };
    use dot_agent_deck::remote_daemon::SshDaemonPort;

    ensure_main_webview(&webview)?;
    let attempt_id = upgrade::validate_attempt_id(&attempt_id)?;
    let scope = crate::dto::DeckScope::resolve(Some(&deck_id))?;
    let endpoint = scope.endpoint().clone();
    let _in_flight = upgrades.begin(&deck_id)?;
    let upgrade_id = upgrades.next_upgrade_id();

    let target = if endpoint.as_local().is_some() {
        upgrade::UpgradeTarget::Local
    } else {
        let lookup = endpoint.clone();
        let path = crate::decks::remotes_path();
        let entry =
            tauri::async_runtime::spawn_blocking(move || upgrade::remote_entry_for(&lookup, &path))
                .await
                .map_err(|error| safe_message(error.to_string()))??;
        upgrade::UpgradeTarget::Remote(Box::new(entry))
    };

    let handle = tokio::runtime::Handle::current();
    let decider_state = upgrades.inner().clone();
    let progress_app = app.clone();
    let decision_app = app.clone();
    let deck_for_run = deck_id.clone();
    let id_for_run = upgrade_id.clone();
    let endpoint_for_run = endpoint.clone();
    let run = tauri::async_runtime::spawn_blocking(move || {
        let plan = UpgradePlan {
            version: upgrade::plan_version(),
            successor: target.successor(),
        };
        let deck_name = target.deck_name();
        let decider = upgrade::DesktopDecider::new(
            decider_state,
            deck_for_run.clone(),
            attempt_id.clone(),
            id_for_run.clone(),
            Box::new(move |event: &upgrade::UpgradeDecisionEvent| {
                let _ = decision_app.emit(upgrade::DECISION_EVENT, event);
            }),
        );
        let mut progress = |progress| {
            let _ = progress_app.emit(
                upgrade::PROGRESS_EVENT,
                upgrade::UpgradeProgressEvent {
                    deck_id: deck_for_run.clone(),
                    attempt_id: attempt_id.clone(),
                    upgrade_id: id_for_run.clone(),
                    progress,
                },
            );
        };
        match target {
            upgrade::UpgradeTarget::Remote(entry) => {
                // What the installer prints along the way is for a terminal;
                // the dialog shows the stages and the outcome instead.
                // The row read once above, for the install as for the port,
                // so both reach the same machine (Greptile 4208066970).
                let installer = SshInstaller::for_entry(
                    &entry,
                    crate::decks::remotes_path(),
                    Box::new(std::io::sink()),
                );
                let port = SshDaemonPort::for_entry(upgrade_ssh_executor(), &entry);
                upgrade_daemon(
                    &deck_name,
                    &plan,
                    &installer,
                    &port,
                    &decider,
                    &mut progress,
                )
            }
            upgrade::UpgradeTarget::Local => {
                let port = match WireDaemonPort::new(
                    &endpoint_for_run,
                    handle,
                    Box::new(crate::daemon_bridge::spawn_local_daemon),
                ) {
                    Ok(port) => port,
                    Err(reason) => {
                        return UpgradeOutcome::Failed {
                            stage: dot_agent_deck::daemon_upgrade::UpgradeStage::Restarting,
                            reason,
                            installed_version: None,
                            old_daemon_gone: false,
                            installed_binary: None,
                        };
                    }
                };
                upgrade_daemon(
                    &deck_name,
                    &plan,
                    &NoInstall,
                    &port,
                    &decider,
                    &mut progress,
                )
            }
        }
    })
    .await;
    // A question a panicked run left waiting is closed, so a late answer is
    // refused rather than read as accepted (Qodo 4222406400).
    upgrades.end_upgrade(&upgrade_id);
    // A run that panicked is settled too, not returned as an error: it may
    // have installed the build or had the restart accepted, so the cleanup
    // below runs for it as well (PRD #1487, Qodo #15).
    let settled = upgrade::settle_run(run);

    // Whatever happened, the handshake held for this deck may describe a
    // daemon that is gone or replaced: drop it, and let the deck's watcher
    // and the snapshot below re-establish against whatever answers now.
    state.daemon.invalidate(&endpoint).await;
    if settled.ends_deck_sessions {
        // The old daemon's terminals ended with it — restarted, or accepted
        // and not verified, or gone after a lost reply, or a run that stopped
        // unexpectedly. This deck's only — the other decks were not touched.
        // A daemon still answering as itself keeps them.
        terminal::detach_deck(&state, &endpoint).await;
    }
    state.request_refetch(&endpoint.identity());
    ensure_snapshot_watchers(&app, &state);
    if let Some(snapshot) = target_deck_snapshot(&state.daemon, &scope).await {
        emit_snapshot(&app, &snapshot);
    }
    Ok(settled.outcome)
}

/// Issue #1600: **Upgrade all**'s check — every remote deck on the deck list,
/// checked at once by the root crate's batch
/// ([`dot_agent_deck::daemon_upgrade_batch::check_all`]). Resolves with what
/// each deck will have done to it, in the crate's words, and a batch id the
/// run names; nothing is installed or restarted. Only the last check can run.
#[tauri::command]
async fn desktop_upgrade_all_check(
    webview: Webview,
    batches: State<'_, upgrade_all::UpgradeAllState>,
) -> Result<upgrade_all::UpgradeAllPlanDto, String> {
    ensure_main_webview(&webview)?;
    let n = batches.begin_check();
    let path = crate::decks::remotes_path();
    let checked = tauri::async_runtime::spawn_blocking(move || upgrade_all::Checked::check(&path))
        .await
        .map_err(|error| safe_message(error.to_string()))??;
    Ok(batches.insert(n, checked))
}

/// Issue #1600: run the batch `batch_id` checked — the older decks upgraded
/// one after another by [`dot_agent_deck::daemon_upgrade_batch::run_plan`],
/// each through the same `upgrade_daemon` a single Upgrade runs. Each deck's
/// start, stages and result are emitted on `desktop://upgrade-all` with
/// `attempt_id`; a daemon with live work asks on `desktop://upgrade-decision`,
/// answered by [`desktop_upgrade_decide`]. A deck whose old daemon may be gone
/// has its terminal sessions ended as a single Upgrade's would be, as soon as
/// its part is over.
///
/// Rejects only when the batch could not start: not the last check, or a deck
/// it would upgrade already being upgraded in this app.
#[tauri::command]
async fn desktop_upgrade_all_run(
    app: AppHandle,
    webview: Webview,
    upgrades: State<'_, upgrade::UpgradeState>,
    batches: State<'_, upgrade_all::UpgradeAllState>,
    batch_id: String,
    attempt_id: String,
) -> Result<upgrade_all::UpgradeAllReportDto, String> {
    use dot_agent_deck::daemon_upgrade_batch::{BatchEvent, DeckResult, run_plan};

    ensure_main_webview(&webview)?;
    let attempt_id = upgrade::validate_attempt_id(&attempt_id)?;
    let (checked, running) = batches.take(&batch_id)?;
    let _slots = checked.reserve(&upgrades)?;
    let stop = running.stop_flag();
    // The deck being upgraded, so a run that stops without reporting it can
    // still let go of what that deck may have lost.
    let in_progress: std::sync::Arc<std::sync::Mutex<Option<String>>> = Default::default();
    let in_progress_run = std::sync::Arc::clone(&in_progress);
    let cleanup_app = app.clone();
    let upgrade_id = upgrades.next_upgrade_id();
    let handle = tokio::runtime::Handle::current();
    let decider_state = upgrades.inner().clone();
    let id_for_run = upgrade_id.clone();
    let run = tauri::async_runtime::spawn_blocking(move || {
        let decision_app = app.clone();
        let decider = upgrade_all::BatchDecider::new(
            decider_state,
            &checked,
            attempt_id.clone(),
            id_for_run,
            std::sync::Arc::new(move |event: &upgrade::UpgradeDecisionEvent| {
                let _ = decision_app.emit(upgrade::DECISION_EVENT, event);
            }),
        );
        let decks = checked.decks();
        let report = run_plan(
            &decks,
            checked.plan(),
            &decider,
            &|| stop.load(std::sync::atomic::Ordering::SeqCst),
            &mut |event| {
                let mut current = in_progress_run
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                match &event {
                    BatchEvent::Started { index, .. } => {
                        *current = checked.deck_ids().get(*index).cloned().flatten();
                    }
                    BatchEvent::Finished { .. } => *current = None,
                    BatchEvent::Progress { .. } => {}
                }
                drop(current);
                // The deck's own cleanup first, so the webview hears its
                // result after the app has let go of its old daemon.
                if let BatchEvent::Finished { index, report } = &event
                    && let (Some(Some(deck_id)), DeckResult::Ran { .. }) =
                        (checked.deck_ids().get(*index), &report.result)
                {
                    handle.block_on(after_batch_deck(
                        &app,
                        deck_id,
                        upgrade_all::ends_sessions(report),
                    ));
                }
                let _ = app.emit(
                    upgrade_all::BATCH_EVENT,
                    upgrade_all::UpgradeAllEventDto::new(
                        &batch_id,
                        &attempt_id,
                        checked.deck_ids(),
                        &event,
                    ),
                );
            },
        );
        upgrade_all::UpgradeAllReportDto::new(&report, checked.deck_ids())
    })
    .await;
    // A question a panicked run left waiting is closed, as for a single Upgrade.
    upgrades.end_upgrade(&upgrade_id);
    drop(running);
    if run.is_err() {
        // A run that stopped mid-deck may have had that deck's restart
        // accepted: treat it as a single Upgrade's interrupted run does, and
        // end its sessions (PRD #1487, Qodo #15).
        let deck = in_progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(deck_id) = deck {
            after_batch_deck(&cleanup_app, &deck_id, true).await;
        }
    }
    run.map_err(|error| {
        safe_message(format!(
            "Upgrade all stopped unexpectedly, so it is not known how far it got: {error}. Reconnect shows what each daemon runs now."
        ))
    })
}

/// Issue #1600: **Stop after this daemon** — the batch `batch_id` starts no
/// deck after the one being upgraded, which finishes.
#[tauri::command]
fn desktop_upgrade_all_stop(
    webview: Webview,
    batches: State<'_, upgrade_all::UpgradeAllState>,
    batch_id: String,
) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    batches.stop(&batch_id)
}

/// Issue #1600: what a single Upgrade does for its deck once it returns, for
/// one deck of Upgrade all: drop the handshake held for it, end its terminal
/// sessions when its old daemon may be gone, and re-establish against
/// whatever answers now. Other decks are not touched.
async fn after_batch_deck(app: &AppHandle, deck_id: &str, ends_sessions: bool) {
    let state = app.state::<DesktopState>();
    let Ok(scope) = crate::dto::DeckScope::resolve(Some(deck_id)) else {
        return;
    };
    let endpoint = scope.endpoint().clone();
    state.daemon.invalidate(&endpoint).await;
    if ends_sessions {
        terminal::detach_deck(&state, &endpoint).await;
    }
    state.request_refetch(&endpoint.identity());
    ensure_snapshot_watchers(app, &state);
    if let Some(snapshot) = target_deck_snapshot(&state.daemon, &scope).await {
        emit_snapshot(app, &snapshot);
    }
}

/// PRD #1487 M5: the decision dialog's answer to the restart question an
/// upgrade is waiting on — `"restart-now"` or `"keep-current"`. Closing the
/// dialog sends `"keep-current"`; an id with no question waiting is refused,
/// and so is an answer to a question that has since been asked again
/// (`question_id` is the one the decision event carried — Greptile
/// 4208066960).
#[tauri::command]
fn desktop_upgrade_decide(
    webview: Webview,
    upgrades: State<'_, upgrade::UpgradeState>,
    upgrade_id: String,
    question_id: u64,
    choice: String,
) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    let choice = upgrade::DecisionChoice::parse(&choice)?;
    upgrades.decide(&upgrade_id, question_id, choice)
}

#[tauri::command]
async fn desktop_run_action(
    app: AppHandle,
    webview: Webview,
    state: State<'_, DesktopState>,
    action: DesktopAction,
) -> Result<DesktopActionResult, DesktopActionError> {
    ensure_main_webview(&webview)?;
    let mut result_agent_id = None;
    let mut result_agent_incarnation = None;
    let mut result_agent_ids = Vec::new();
    let mut result_terminal = None;
    let mut result_message = None;

    match action {
        DesktopAction::Refresh => {}
        DesktopAction::Bootstrap { start_if_missing } => {
            let snapshot = bootstrap(&BootstrapOptions { start_if_missing }, &state.daemon).await;
            emit_snapshot(&app, &snapshot);
            ensure_snapshot_watchers(&app, &state);
            ensure_explicit_start_connected(start_if_missing, &snapshot)?;
            return Ok(DesktopActionResult {
                ok: snapshot.connection.status == ConnectionStatus::Connected,
                agent_id: None,
                agent_incarnation: None,
                agent_ids: Vec::new(),
                terminal: None,
                message: None,
                snapshot,
            });
        }
        DesktopAction::StartAgent {
            deck_id,
            command,
            cwd,
            display_name,
            rows,
            cols,
            authoring_kind,
            runs_in,
        } => {
            let started = start_agent_action(
                &state,
                &deck_id,
                StartAgentRequest {
                    command,
                    cwd,
                    display_name,
                    rows,
                    cols,
                    authoring_kind,
                    runs_in,
                },
            )
            .await?;
            // PRD #1223 M3: the TARGET deck, directly — the tail below
            // refreshes only the selected one. The watcher nudge is what keeps
            // that deck's next watcher emit from answering out of a fold that
            // has never heard of the new agent and taking it off screen again.
            if let Some(snapshot) = target_deck_snapshot(&state.daemon, &started.scope).await {
                emit_snapshot(&app, &snapshot);
            }
            state.request_refetch(&started.scope.identity());
            result_agent_id = Some(started.agent_id);
            result_agent_incarnation = Some(started.incarnation);
        }
        DesktopAction::StartOrchestration {
            deck_id,
            path,
            orchestration,
            display_title,
            config_revision,
            rows,
            cols,
        } => {
            let started = start_orchestration_action(
                &state,
                &deck_id,
                StartOrchestrationRequest {
                    path,
                    orchestration,
                    display_title,
                    config_revision,
                    rows,
                    cols,
                },
            )
            .await?;
            // The target deck directly, as after a plain start (PRD #1223 M3).
            if let Some(snapshot) = target_deck_snapshot(&state.daemon, &started.scope).await {
                emit_snapshot(&app, &snapshot);
            }
            state.request_refetch(&started.scope.identity());
            result_agent_id = Some(started.start_agent_id);
            result_agent_incarnation = Some(started.incarnation);
            result_agent_ids = started.agent_ids;
        }
        DesktopAction::StopAgent {
            deck_id,
            agent_id,
            incarnation,
            keep_worktree,
            work,
            discard,
        } => {
            if work == crate::dto::ClosingWork::Save {
                let role = crate::dto::StopOrchestrationRole {
                    agent_id: agent_id.clone(),
                    name: String::new(),
                    incarnation: incarnation.clone(),
                };
                save_work_first(&state, &deck_id, &[role]).await?;
            }
            let how = StopHow::new(keep_worktree, work, &discard, &agent_id);
            let scope = stop_agent_action(&state, &deck_id, &agent_id, &incarnation, how)
                .await
                .map_err(|error| stop_error(&agent_id, error))?;
            // PRD #1223 U4: the TARGET deck, directly, for the StartAgent
            // arm's reason — the tail below refreshes only the selected one.
            if let Some(snapshot) = target_deck_snapshot(&state.daemon, &scope).await {
                emit_snapshot(&app, &snapshot);
            }
            state.request_refetch(&scope.identity());
            result_agent_id = Some(agent_id);
        }
        DesktopAction::StopOrchestration {
            deck_id,
            roles,
            keep_worktree,
            work,
            discard,
        } => {
            if work == crate::dto::ClosingWork::Save {
                save_work_first(&state, &deck_id, &roles).await?;
            }
            // PRD #2662 M5b (Qodo, PR #2732): Stop anyway loses the work of
            // the roles the question named, and no other's.
            let how = |agent_id: &str| StopHow::new(keep_worktree, work, &discard, agent_id);
            let (scope, outcome) =
                stop_orchestration_action_each(&state, &deck_id, &roles, keep_worktree, &how).await;
            // Refreshed whatever the outcome: a close that could not confirm
            // every stop has still stopped the rest.
            if let Some(scope) = &scope {
                if let Some(snapshot) = target_deck_snapshot(&state.daemon, scope).await {
                    emit_snapshot(&app, &snapshot);
                }
                state.request_refetch(&scope.identity());
            }
            outcome.map_err(|failure| {
                if failure.unsaved_work.is_empty() {
                    DesktopActionError::launch(failure.message, failure.unconfirmed_stops)
                } else {
                    DesktopActionError::unsaved_work(failure.unsaved_work, failure.also_failed)
                }
            })?;
            result_agent_ids = roles.into_iter().map(|role| role.agent_id).collect();
        }
        DesktopAction::StopDaemon { deck_id, force } => {
            // Issue #1073: the deck the control was pressed on, which on the
            // overview need not be the selected one.
            let (scope, message) = stop_daemon_action(&state, &deck_id, force).await?;
            // The TARGET deck, directly, for the StopAgent arm's reason — the
            // tail below refreshes only the selected one.
            if let Some(snapshot) = target_deck_snapshot(&state.daemon, &scope).await {
                emit_snapshot(&app, &snapshot);
            }
            state.request_refetch(&scope.identity());
            result_message = Some(message);
        }
        DesktopAction::AllowBuildMismatch { deck_id } => {
            // Session-scoped and nothing else: no daemon call beyond a
            // handshake, no persistence, no restart. The refusal it lifts is
            // the desktop's own contract comparison, so the whole act is
            // setting a process flag and classifying the handshake again.
            //
            // Issue #1472: against the deck the button was pressed on, which
            // on the overview need not be the selected one, and VERIFIED —
            // `connect_anyway` handshakes that deck again under the allowance.
            // Its snapshot is emitted here so the deck's group updates at once
            // rather than on its watcher's next retry, and a deck that still
            // did not connect is reported as a failure instead of announced as
            // connected.
            //
            // It returns here rather than through the tail's
            // `refresh_and_emit`, which would fetch the SELECTED deck too: on
            // the overview that is usually another deck, and a slow one would
            // hold the confirmation open after this one had connected. Every
            // other deck re-reads the allowance on its own watcher's next pass.
            let scope = crate::dto::DeckScope::resolve(deck_id.as_deref())?;
            let snapshot =
                crate::daemon_bridge::connect_anyway(&state.daemon, scope.endpoint()).await;
            emit_snapshot(&app, &snapshot);
            if let Some(failure) =
                crate::daemon_bridge::connect_anyway_failure(&snapshot.connection)
            {
                return Err(failure.into());
            }
            return Ok(DesktopActionResult {
                ok: true,
                agent_id: None,
                agent_incarnation: None,
                agent_ids: Vec::new(),
                terminal: None,
                message: Some(
                    "Connected anyway for this session; the mismatch stays on screen.".into(),
                ),
                snapshot,
            });
        }
        DesktopAction::AttachTerminal {
            agent_id,
            on_output,
            incarnation,
        } => {
            let channel: Channel<Response> = on_output.channel_on(webview.clone());
            // PRD #882: this action carries no measured geometry (it is the
            // declarative attach path, not the tile's own), so it declares no
            // viewport and constrains nothing. The tile's first resize registers
            // its size a frame later.
            // No deck: this action is the legacy declarative attach path and has
            // always meant the selected deck. The webview's own attach command
            // names one.
            let attached = terminal::attach(
                &app,
                &state,
                None,
                agent_id.clone(),
                incarnation,
                channel,
                None,
            )
            .await?;
            result_agent_id = Some(agent_id);
            result_terminal = Some(attached);
        }
        DesktopAction::DetachTerminal { session_id } => {
            terminal::detach(&state, &session_id).await?;
        }
    }

    let snapshot = refresh_and_emit(&app, &state.daemon).await;
    Ok(DesktopActionResult {
        ok: true,
        agent_id: result_agent_id,
        agent_incarnation: result_agent_incarnation,
        agent_ids: result_agent_ids,
        terminal: result_terminal,
        message: result_message,
        snapshot,
    })
}

/// PRD #1105 M11 step 4: the focus state a window event reports, if it reports
/// one. Only `Focused` does; every other window event says nothing about focus.
fn window_focus(event: &tauri::WindowEvent) -> Option<bool> {
    match event {
        tauri::WindowEvent::Focused(focused) => Some(*focused),
        _ => None,
    }
}

/// PRD #1401 — open the in-app pull request browser on `url` over `bounds`
/// (the agent screen's frame, in the window's logical pixels), or move the open
/// one there. Only a github.com pull request URL is accepted. Answers the
/// open's generation, which the closed event carries.
#[tauri::command]
async fn desktop_pr_browser_open(
    webview: Webview,
    url: String,
    bounds: pr_browser::Bounds,
) -> Result<u64, String> {
    ensure_main_webview(&webview)?;
    pr_browser::open(webview.app_handle(), &url, bounds).await
}

/// PRD #1401 — the frame moved: put the open browser over it again.
#[tauri::command]
async fn desktop_pr_browser_bounds(
    webview: Webview,
    bounds: pr_browser::Bounds,
) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    pr_browser::set_bounds(webview.app_handle(), bounds)
}

/// PRD #1401 — hide the open browser while one of the app's dialogs is over
/// it, and show it again after.
#[tauri::command]
async fn desktop_pr_browser_visible(webview: Webview, visible: bool) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    pr_browser::set_visible(webview.app_handle(), visible)
}

/// PRD #1401 — the toolbar's Back.
#[tauri::command]
async fn desktop_pr_browser_back(webview: Webview) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    pr_browser::back(webview.app_handle())
}

/// PRD #1401 — a spoken scroll, applied to the page from the app.
#[tauri::command]
async fn desktop_pr_browser_scroll(
    webview: Webview,
    scroll: pr_browser::Scroll,
) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    pr_browser::scroll(webview.app_handle(), scroll)
}

/// PRD #1401 — Open in browser: the page on screen in the system browser,
/// then close the in-app one.
#[tauri::command]
async fn desktop_pr_browser_open_external(webview: Webview) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    pr_browser::open_external(webview.app_handle()).await
}

/// PRD #1401 — close the browser: the toolbar's Close, `Escape` in the app
/// and voice's "close".
#[tauri::command]
async fn desktop_pr_browser_close(webview: Webview) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    pr_browser::close(webview.app_handle())
}

/// PRD #1401 — Settings → Sign out of GitHub: clear the browser's profile.
#[tauri::command]
async fn desktop_pr_browser_sign_out(webview: Webview) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    pr_browser::sign_out(webview.app_handle()).await
}

/// PRD #802's audit blocker: release the microphone — and, since the sleep
/// work, the machine with it.
///
/// # Why this is Rust's job and not the panel's
///
/// The recording's lifetime is owned here — [`voice::CaptureSession`] holds the
/// device stream and the captured audio, and the webview holds neither. What
/// used to end a recording on teardown was a React passive-effect cleanup in
/// `desktop/src/components/VoiceControlPanel.tsx` making an asynchronous IPC
/// call, and a webview that is going away is not guaranteed to run it, let
/// alone to let it finish: a hard reload, a crashed web-content process, a
/// destroyed window. The device then stayed open with nothing left that could
/// close it, and the replacement panel — which initialises its toggle to *off*
/// — said `Voice off` over it.
///
/// It compounds past the length cap. [`voice::CaptureSession::cap_reached`]
/// releases the device on purpose but KEEPS the audio and leaves the session
/// `Recording`, so the utterance stays the user's to send or discard; a webview
/// lost at that moment left up to 960 KB of captured speech in the session with
/// nothing able to reach it, and every later start refused because
/// `accepts_start` takes neither `Recording` nor `Transcribing`.
///
/// # It releases the sleep inhibit too, and NOT because this function
/// remembers to
///
/// Voice holds a second invisible resource: a sleep inhibit, taken so a machine
/// being driven by speech — which generates no input events — is not suspended
/// by its own idle timer. It leaks the same ways the device does and costs more
/// when it leaks, since a stuck one keeps a laptop awake indefinitely with
/// nothing on screen to explain it.
///
/// So every teardown trigger below releases both. What makes that true is not
/// this function and not a convention at the call sites: [`voice::VoiceHold`]
/// keeps the capture session **private**, so `release` is the only cancel this
/// file can spell, and `release` does both. See that module's docs.
///
/// # What it costs where it is called
///
/// `release` is idempotent and never refused, so every call site can be
/// unconditional. It drops the stream, and a real `CpalStream::drop` joins the
/// device thread — so this is as slow as the platform's own teardown, on
/// whichever thread calls it. That is accepted deliberately at all three call
/// sites: they are the window going away, the document being replaced and the
/// app exiting, and a release that is *scheduled* rather than done is a release
/// that may not happen before the process does. The inhibit goes first and is
/// the cheap half — it cannot be what makes this slow.
fn release_microphone(voice: &VoiceState) -> voice::CaptureStatus {
    voice.hold.release()
}

/// Whether a window event means the webview holding the Voice button is gone.
///
/// `CloseRequested` as well as `Destroyed`, because the two are not one
/// sequence: a close the app vetoes never reaches `Destroyed`, and a close it
/// does not veto reaches it after the window is already unusable. Releasing on
/// both is harmless — [`release_microphone`] is idempotent — and releasing on
/// only the second would mean the microphone outlived the window whenever the
/// platform delivered no `Destroyed` at all.
///
/// Every other window event — focus, move, resize, theme — says nothing about
/// whether the webview is still there, and must not release a live recording.
fn window_ends_capture(event: &tauri::WindowEvent) -> bool {
    matches!(
        event,
        tauri::WindowEvent::CloseRequested { .. } | tauri::WindowEvent::Destroyed
    )
}

/// Whether a window event means the dashboard's document is gone for good,
/// for state that document owns ([`main_document_ended`]).
///
/// `Destroyed` only, unlike [`window_ends_capture`]: a close the app vetoes
/// leaves the document, and the Fleet it shows, on screen, so a vetoed
/// `CloseRequested` must not tell the backend that Fleet closed.
fn window_ends_document(event: &tauri::WindowEvent) -> bool {
    matches!(event, tauri::WindowEvent::Destroyed)
}

/// PRD #2557 (round-3 verification, 2026-11-28): the dashboard's document is
/// gone — the window destroyed, a reload or navigation started, or (on
/// Apple's platforms) its web content process terminated — so what only that
/// document said goes with it. Today that is Fleet being open
/// ([`DesktopState::set_fleet_open`]): the React cleanup that would say
/// `false` does not run when the document is replaced or its process dies,
/// and without this the deck watchers kept re-reading fleet listings on every
/// membership change and reconciliation tick with no Fleet on screen. A
/// replacement document that shows Fleet says so again when it mounts.
fn main_document_ended(state: &DesktopState) {
    state.set_fleet_open(false);
}

/// The app's compiled context. One expansion of `generate_context!` only: on
/// macOS each one embeds an `_EMBED_INFO_PLIST` symbol, so a second one in a
/// test build fails to link.
pub(crate) fn app_context<R: tauri::Runtime>() -> tauri::Context<R> {
    tauri::generate_context!()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Issue #1350: the decks a pre-#1350 build kept in `desktop.toml` move to
    // the shared `remotes.toml` here, once per launch and before anything below
    // reads a snapshot — `appearance::init()` is the first — so the first
    // snapshot already shows them and `load_snapshot` stays read-only.
    settings::migrate_legacy_decks();
    let app = tauri::Builder::default()
        .manage(DesktopState::default())
        // PRD #802 M7: the capture session. Opens no device until a `start`.
        .manage(VoiceState::default())
        // PRD #1487 M5: the running upgrades and the restart questions they wait on.
        .manage(upgrade::UpgradeState::default())
        // Issue #1600: the last Upgrade all check, and the batch running from it.
        .manage(upgrade_all::UpgradeAllState::default())
        // Issue #1635: the plans last shown and the one upgrade of this app's own copies.
        .manage(self_upgrade::SelfUpgradeState::default())
        // Issue #845: the stored Light/Dark choice reaches the document root
        // before the webview parses the document, so the first painted frame is
        // already the one the user chose. Registered before `build()`, which is
        // what puts it in the plugin store ahead of the config-declared window.
        .plugin(appearance::init())
        // Issue #1403: the terminal copy chord's clipboard write, and (issue
        // #1964) the terminal's paste on macOS. The page may only write and
        // read text through it (`capabilities/default.json`).
        .plugin(tauri_plugin_clipboard_manager::init())
        // Issue #2075: the one notification for a question left unanswered.
        // The page may only post through it (`capabilities/default.json`).
        .plugin(tauri_plugin_notification::init())
        // PRD #744: apply the stored zoom before the webview has run any of our
        // JavaScript, so a user at 150% does not watch the app paint at 100%
        // and then jump. That is the whole reason this leg exists Rust-side;
        // the frontend applies only on *change*.
        //
        // Note this is a deliberate departure from PRD #743's arrangement,
        // whose one effect applies the appearance on load AND on change
        // precisely so there is "no second path that could disagree with this
        // one" (`App.tsx`). Appearance now has a Rust-side pre-paint leg too
        // (issue #845, the `.plugin(..)` above), so that is no longer what
        // separates them — the split is on the *frontend* side: appearance's
        // effect still applies on load as well as on change, so the two legs
        // agree by construction, while zoom's frontend applies only on change
        // and this leg is the sole thing that sets the initial level. Zoom
        // therefore pays the price #743 warns about and appearance does not:
        // if this leg regresses, the window comes up at 100% while the
        // Settings row reads the stored level. PRD #744's document records the
        // condition under which the split should be given up:
        // `https://github.com/vfarcic/dot-agent-deck/blob/764d6c144994d546936d879e2fdd624b0e202ec0/prds/done/744-desktop-zoom-text-size.md`.
        //
        // A missing window is not an error. `load_snapshot` never fails, and a
        // default level makes this a no-op rather than a special case.
        .setup(|app| {
            init_features();
            let stored = settings::load_snapshot().settings;
            // PRD #741 M7: the stored deck selection goes into force before the
            // first snapshot, so the app connects to the deck the user chose
            // rather than to the local one and then switching. An unresolvable
            // selection falls back to local **with a reason**, which the
            // connection banner renders — a silent substitution is how a user
            // ends up acting on the wrong machine's agents.
            crate::dto::apply_settings_selection(&stored);
            // Issue #2663: a deck list changed outside the app (`remote add`,
            // `remote test`, `remote remove` in a terminal, or the Add a deck
            // agent) goes into force within a poll, without a restart.
            deck_list_watch::spawn(app.handle().clone(), deck_list_watch::rows_of(&stored));
            if let Some(window) = app.get_webview_window("main") {
                apply_zoom(window.as_ref(), stored.zoom.level);
                // PRD #1105 M11: seed the focus state, in case the window came up
                // focused before a `Focused` event could be delivered. Nothing is
                // attached yet, so there is nothing to claim — this only decides
                // whether the first pane opened claims on its deck.
                if let Ok(focused) = window.is_focused() {
                    app.state::<DesktopState>().set_window_focused(focused);
                }
            }
            Ok(())
        })
        // PRD #1105 M11 step 4: the window's focus changes are the desktop's
        // focus signal — see `terminal::window_focus_changed` for why this event
        // rather than the webview's own, which decks it claims on, and why typing
        // does not also claim. Handled right here rather than in a task spawned
        // per event, so reports are recorded in the order the event loop
        // delivers them; the claims themselves are spawned inside it, and are
        // dropped by the next report if still unsent.
        .on_window_event(|window, event| {
            if let Some(focused) = window_focus(event) {
                let _ = terminal::window_focus_changed(&window.state::<DesktopState>(), focused);
            }
            // PRD #802's audit blocker, teardown trigger 1: the window holding
            // the Voice button is going away, so the microphone goes with it.
            // See `release_microphone` for why the webview's own cleanup is not
            // enough, and `window_ends_capture` for which events count.
            //
            // `try_state` rather than `state`: the latter panics when nothing is
            // managed, and this runs on the event loop where a panic takes the
            // app with it. The voice state IS managed — first line of this
            // builder — so the `None` arm is unreachable rather than a case.
            if window.label() == "main"
                && window_ends_capture(event)
                && let Some(voice) = window.try_state::<VoiceState>()
            {
                release_microphone(&voice);
            }
            // PRD #2557: the document that said Fleet was open is gone.
            if window.label() == "main"
                && window_ends_document(event)
                && let Some(state) = window.try_state::<DesktopState>()
            {
                main_document_ended(&state);
            }
        })
        // PRD #802's audit blocker, teardown trigger 2: the DOCUMENT is being
        // replaced without the window going anywhere — a hard reload, or a
        // webview the platform lost and recreated. The panel that was holding
        // the microphone is gone by the time this fires, and the one about to
        // mount initialises its toggle to off, so this is the release its own
        // cleanup could not be relied on to make.
        //
        // `Started` rather than `Finished`: the old document is already gone and
        // the new one has not run any of our JavaScript, which is exactly the
        // window in which nothing else would close the device. The app's first
        // load reaches here too and is a no-op, since the session is idle.
        .on_page_load(|webview, payload| {
            if webview.label() == "main"
                && payload.event() == tauri::webview::PageLoadEvent::Started
                && let Some(voice) = webview.try_state::<VoiceState>()
            {
                release_microphone(&voice);
            }
            // PRD #2557: a reload or navigation replaces the document that
            // said Fleet was open; the one about to mount says so again if it
            // shows Fleet.
            if webview.label() == "main"
                && payload.event() == tauri::webview::PageLoadEvent::Started
                && let Some(state) = webview.try_state::<DesktopState>()
            {
                main_document_ended(&state);
            }
            // PRD #1401: the document that owned the pull request browser's
            // toolbar is gone, so the browser goes with it rather than staying
            // drawn over a page that no longer knows it is there.
            if webview.label() == "main"
                && payload.event() == tauri::webview::PageLoadEvent::Started
                && let Err(error) = pr_browser::close(webview.app_handle())
            {
                eprintln!("dot-agent-deck-desktop: {error}");
            }
        });
    // PRD #802's audit blocker, teardown trigger 3: the web content PROCESS
    // died. The chain is broken here rather than continued because this hook
    // exists only on Apple's platforms — `Builder::on_web_content_process_
    // terminate` is `#[cfg(any(target_os = "macos", target_os = "ios"))]` in
    // tauri itself, and a `#[cfg]` cannot be attached to one call in a method
    // chain.
    //
    // **So the crash case is covered on macOS and NOT on Linux**, which is
    // worth stating rather than leaving to be discovered: Tauri exposes no
    // equivalent for WebKitGTK, so a Linux web-process crash is released by
    // whichever of the other two triggers arrives first — the reload that
    // follows it, or app exit. Nothing here can do better without a hook that
    // does not exist.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let app = app.on_web_content_process_terminate(|webview| {
        if webview.label() == "main"
            && let Some(voice) = webview.try_state::<VoiceState>()
        {
            release_microphone(&voice);
        }
        // PRD #2557: the process holding the document that said Fleet was
        // open is gone. On Linux the reload that follows a crash resets it.
        if webview.label() == "main"
            && let Some(state) = webview.try_state::<DesktopState>()
        {
            main_document_ended(&state);
        }
    });
    let app = app
        .invoke_handler(tauri::generate_handler![
            desktop_worktree_close_preview,
            desktop_get_snapshot,
            desktop_new_agent_orchestrations,
            trust_review::desktop_project_trust_state,
            trust_review::desktop_approve_project_trust,
            trust_review::desktop_deny_trust_request,
            agent_permission::desktop_answer_agent_permission,
            agent_permission::desktop_declare_agent_permission_dialog,
            star_prompt::desktop_star_prompt_launch,
            star_prompt::desktop_star_prompt_choose,
            antigravity_notice::desktop_antigravity_notice_start,
            antigravity_notice::desktop_antigravity_notice_choose,
            desktop_open_install_docs,
            desktop_open_web_page,
            desktop_list_directories,
            desktop_generate_config,
            desktop_agent_opened,
            agent_cards_consume,
            agent_cards_list,
            agent_card_invoke,
            agent_card_invoke_batch,
            agent_card_catalog_edit,
            fleet_views_list,
            fleet_view_open,
            fleet_view_request,
            fleet_view_control,
            send_fleet_view_message,
            cancel_typed_press,
            typed_press_status,
            interrupted_work_list,
            substrate_settings,
            substrate_set,
            substrate_allow,
            substrate_fetch_work,
            substrate_project_note,
            substrate_kube_contexts,
            substrate_set_cluster,
            substrate_discover,
            substrate_test,
            interrupted_work_show,
            interrupted_work_reclaim,
            interrupted_work_dismiss,
            interrupted_work_restore,
            interrupted_work_start_over,
            send_saved_task,
            desktop_new_agent_options,
            desktop_bootstrap,
            desktop_reconnect_deck,
            desktop_start_daemon,
            desktop_terminal_attach,
            desktop_terminal_write,
            desktop_terminal_resize,
            desktop_terminal_set_shown,
            desktop_terminal_detach,
            desktop_features,
            desktop_get_settings,
            desktop_set_settings,
            desktop_rename_deck,
            desktop_default_deck_name,
            desktop_check_deck_name,
            desktop_test_endpoint,
            desktop_set_zoom,
            desktop_run_action,
            desktop_upgrade_daemon,
            desktop_upgrade_decide,
            desktop_upgrade_all_check,
            desktop_upgrade_all_run,
            desktop_upgrade_all_stop,
            self_upgrade::desktop_self_upgrade_check,
            self_upgrade::desktop_self_upgrade_run,
            self_upgrade::desktop_self_upgrade_relaunch,
            desktop_secret_status,
            desktop_store_secret,
            desktop_forget_secret,
            desktop_voice_start,
            desktop_voice_stop,
            desktop_voice_status,
            desktop_voice_cancel,
            desktop_voice_boundary,
            desktop_voice_resolve,
            desktop_voice_reading_start,
            desktop_voice_reading_stop,
            desktop_voice_choice,
            desktop_voice_number,
            desktop_voice_question,
            desktop_voice_answer_question,
            desktop_voice_answer_cancel,
            desktop_voice_commands,
            desktop_voice_speech_plan,
            desktop_voice_speech_audio,
            desktop_pr_browser_open,
            desktop_pr_browser_bounds,
            desktop_pr_browser_visible,
            desktop_pr_browser_back,
            desktop_pr_browser_scroll,
            desktop_pr_browser_open_external,
            desktop_pr_browser_close,
            desktop_pr_browser_sign_out,
        ])
        .build({
            let mut context = app_context();
            display_name::apply(&mut context);
            context
        })
        .expect("failed to build dot-agent-deck desktop application");
    app.run(|app_handle, event| {
        if matches!(
            event,
            tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
        ) {
            let state = app_handle.state::<DesktopState>();
            let voice_state = app_handle.state::<VoiceState>();
            // PRD #1487 M5: a restart question still open is answered Keep
            // current daemon — nothing is stopped by the app going away.
            app_handle.state::<upgrade::UpgradeState>().abandon_all();
            tauri::async_runtime::block_on(release_on_exit(&state, &voice_state));
        }
    });
}

/// Everything the app lets go of on its way out.
///
/// Extracted from the `RunEvent` closure so it can be driven from a test: the
/// closure itself needs a built `tauri::App` and a real event loop, and what is
/// worth pinning is the release rather than the plumbing that calls it.
///
/// **The microphone goes FIRST**, and the order is the point rather than
/// housekeeping (PRD #802's audit blocker, teardown trigger 4). The sleep
/// inhibit goes with it, inside the same call — see [`release_microphone`].
/// This runs on
/// `ExitRequested` as well as `Exit`, and the two steps after it are the slow
/// ones — a detach writes a frame over a transport that may be an `ssh` child
/// on its way out, bounded at 250 ms *per session*, and the tunnels close after
/// that. Releasing the device behind them would leave a microphone open for the
/// whole of a teardown that has nothing to do with it, and an exit the platform
/// does not wait out would leave it open for good.
async fn release_on_exit(state: &DesktopState, voice: &VoiceState) {
    release_microphone(voice);
    terminal::detach_all(state).await;
    // PRD #741 M7, teardown trigger 4: every `ssh -N -L` child this process
    // owns dies with the app. `Drop` on the last lease is what actually signals
    // the process group; this is what drops the map's handle so there is a last
    // lease to drop.
    state.tunnels.close_all().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashSet, VecDeque};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// A subscription that never delivers an event, as on a quiet deck, and
    /// records when it is dropped.
    struct QuietSubscription(Arc<AtomicBool>);

    impl Drop for QuietSubscription {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    impl EventSource for QuietSubscription {
        fn next_event(
            &mut self,
        ) -> impl std::future::Future<Output = std::io::Result<Option<BroadcastMsg>>> + Send
        {
            std::future::pending()
        }
    }

    /// PR #2378 review: a watcher leaving a subscription on a deck that sends
    /// nothing more ends that subscription's reader, and with it the daemon
    /// connection, rather than leaving it blocked beside its replacement.
    /// Dropping the receiver alone, which is all the watcher used to do, does
    /// not reach a reader parked in `next_event`.
    #[tokio::test]
    async fn dropping_the_event_reader_ends_a_quiet_subscription() {
        let dropped = Arc::new(AtomicBool::new(false));
        let (events, reader) = spawn_event_reader(QuietSubscription(Arc::clone(&dropped)));
        drop(events);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !dropped.load(Ordering::SeqCst),
            "the receiver alone does not end a reader no event wakes"
        );
        drop(reader);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !dropped.load(Ordering::SeqCst) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the subscription outlived its dropped reader"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// PRD #2374 (PR #2378 review): the bridge serves cards on the webview's
    /// request and never on the experimental flag. Before `agent_cards_consume`
    /// `agent_cards_list` answers `None` without resolving the deck or asking
    /// a daemon — with the flag ON — and the watchers' card signal reads
    /// false, so none subscribes with card doorbells or pushes cards. After it
    /// the signal moves (the edge a doorbell-less subscription re-subscribes
    /// on), a second request moves nothing, and the same call goes on to the
    /// deck — with the flag OFF (an unknown deck here, so it fails there).
    ///
    /// A plain `#[test]` driving its own runtime, so the features lock (a std
    /// mutex) is held for the whole test without being held across an await.
    #[test]
    fn card_reads_follow_the_webview_request_not_the_flag() {
        use dot_agent_deck::features::{self, Features};
        let _lock = crate::features_lock::lock_features();
        let _restore = crate::features_lock::RestoreFeatures::current();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let state = DesktopState::default();
        let mut signal = state.agent_cards_signal();

        features::set_for_test(Features::test_with(true));
        assert!(!*signal.borrow_and_update());
        assert!(!state.agent_cards_consumed());
        assert!(matches!(
            runtime.block_on(agent_cards_list_on(&state, "no-such-deck")),
            Ok(None)
        ));

        state.consume_agent_cards();
        assert!(signal.has_changed().unwrap());
        assert!(*signal.borrow_and_update());
        state.consume_agent_cards();
        assert!(!signal.has_changed().unwrap());

        features::set_for_test(Features::test_with(false));
        assert!(state.agent_cards_consumed());
        assert!(
            runtime
                .block_on(agent_cards_list_on(&state, "no-such-deck"))
                .is_err()
        );
    }

    /// A reading session whose task runs until aborted, and records being
    /// dropped (aborted) and its ender being called.
    fn held_session(sessions: &ReadingSessions) -> (u64, Arc<AtomicBool>, Arc<AtomicUsize>) {
        struct Dropped(Arc<AtomicBool>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let aborted = Arc::new(AtomicBool::new(false));
        let ended = Arc::new(AtomicUsize::new(0));
        let guard = Dropped(Arc::clone(&aborted));
        let told = Arc::clone(&ended);
        let ticket = sessions.begin();
        let id = sessions
            .start(
                ticket,
                move || async move {
                    let _guard = guard;
                    std::future::pending::<()>().await;
                },
                Box::new(move || {
                    told.fetch_add(1, Ordering::SeqCst);
                }),
            )
            .expect("a start with the switch on installs");
        (id, aborted, ended)
    }

    fn wait_for(flag: &AtomicBool) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !flag.load(Ordering::SeqCst) {
            assert!(
                std::time::Instant::now() < until,
                "the session task was not aborted"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Scenario (audit A-B1, decision 3 of 2026-10-09): with Reading on and
    /// two agents being read, the user turns Reading off in Settings and
    /// saves; both sessions' tasks are aborted at once (no further summary can
    /// be requested) and the webview is told once on each. A save that keeps
    /// the switch on leaves them alone, and a stop the webview asked for ends
    /// that session only and does not tell it.
    #[test]
    fn voice_reading_a_settings_save_without_consent_ends_every_session() {
        let consenting = |reading| DesktopSettings {
            voice: Some(crate::settings::VoiceSettings {
                reading,
                ..crate::settings::VoiceSettings::default()
            }),
            ..DesktopSettings::default()
        };
        let sessions = ReadingSessions::default();
        let (_, aborted, ended) = held_session(&sessions);
        let (_, other_aborted, other_ended) = held_session(&sessions);
        sessions.end_unless_consented(&consenting(crate::settings::ReadingConsent::On));
        assert_eq!(ended.load(Ordering::SeqCst), 0);
        assert!(!aborted.load(Ordering::SeqCst));

        sessions.end_unless_consented(&consenting(crate::settings::ReadingConsent::Off));
        wait_for(&aborted);
        wait_for(&other_aborted);
        assert_eq!(ended.load(Ordering::SeqCst), 1);
        assert_eq!(other_ended.load(Ordering::SeqCst), 1);
        // Nothing left to end: a second save says nothing more.
        sessions.end_unless_consented(&DesktopSettings::default());
        assert_eq!(ended.load(Ordering::SeqCst), 1);

        let (id, aborted, ended) = held_session(&sessions);
        let (_, kept_aborted, _) = held_session(&sessions);
        sessions.stop(id);
        wait_for(&aborted);
        assert_eq!(ended.load(Ordering::SeqCst), 0);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(
            !kept_aborted.load(Ordering::SeqCst),
            "stopping one session ended another"
        );
    }

    /// Scenario (PR #1617's third review): with reading on and a provider
    /// speech request in flight, the user turns Reading off and the
    /// save's deck work (retargeting the selection against a daemon) is slow.
    /// The reading session ends and the speech request is cancelled before
    /// that deck work finishes, and the next save is not held behind it.
    #[tokio::test]
    async fn voice_reading_a_save_ends_reading_and_speech_before_its_deck_work() {
        let voice_state = VoiceState::default();
        let (_, aborted, ended) = held_session(&voice_state.reading);
        let intent = crate::settings::IntentSettings::for_backend(
            crate::settings::IntentBackend::OpenaiCompatible,
        );
        let mut revoked = Box::pin(voice_state.speech.revoked(intent.clone(), "Finished."));
        let off = DesktopSettings {
            voice: Some(crate::settings::VoiceSettings {
                intent,
                reading: crate::settings::ReadingConsent::Off,
                ..crate::settings::VoiceSettings::default()
            }),
            ..DesktopSettings::default()
        };
        let order = voice_state.saves.lock().await;
        let (finish_deck_work, deck_work) = tokio::sync::oneshot::channel::<()>();
        let told = AtomicUsize::new(0);
        let save = voice_state.put_saved_in_force(
            order,
            &off,
            |consented| {
                assert!(!consented);
                told.fetch_add(1, Ordering::SeqCst);
            },
            async {
                let _ = deck_work.await;
            },
        );
        tokio::pin!(save);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut save)
                .await
                .is_err(),
            "the deck work is still running"
        );
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut revoked)
                .await
                .ok(),
            Some(voice::speech::PROVIDER_SPEECH_NOT_PERMITTED.to_string()),
            "the speech request was not cancelled before the deck work finished"
        );
        assert_eq!(ended.load(Ordering::SeqCst), 1);
        assert_eq!(
            told.load(Ordering::SeqCst),
            1,
            "the webviews were not told before the deck work finished"
        );
        wait_for(&aborted);
        assert!(
            voice_state.saves.try_lock().is_ok(),
            "the next save waits on this one's deck work"
        );
        finish_deck_work.send(()).expect("the deck work is waiting");
        save.await;
    }

    /// Scenario (PR #1617's fourth review): a save that turns Reading off
    /// tells the webviews even when this process holds no reading session — a
    /// start can be in progress, or another window's speech can be playing,
    /// with nothing here to end — and a save that keeps it on tells them it is
    /// on, so a start refused before the save reached the disk is retried.
    #[tokio::test]
    async fn voice_reading_every_save_tells_the_webviews_whether_reading_is_on() {
        let voice_state = VoiceState::default();
        let consenting = |reading| DesktopSettings {
            voice: Some(crate::settings::VoiceSettings {
                reading,
                ..crate::settings::VoiceSettings::default()
            }),
            ..DesktopSettings::default()
        };
        let told = Mutex::new(Vec::new());
        for (settings, expected) in [
            (consenting(crate::settings::ReadingConsent::On), true),
            (consenting(crate::settings::ReadingConsent::Off), false),
            (DesktopSettings::default(), false),
        ] {
            let order = voice_state.saves.lock().await;
            voice_state
                .put_saved_in_force(
                    order,
                    &settings,
                    |consented| told.lock().unwrap().push(consented),
                    async {},
                )
                .await;
            assert_eq!(told.lock().unwrap().last(), Some(&expected));
        }
        assert_eq!(told.lock().unwrap().len(), 3);
    }

    /// Scenario (decision 3 of 2026-10-09): what a reading start answers
    /// reaches the webview in the shape `ReadingStartDto` reads — a refusal
    /// about the deck marked `deck`, one about the agent marked `agent`, an
    /// agent that left its deck as `gone`, and a deck at its reader bound as
    /// `busy`.
    #[test]
    fn voice_reading_start_answers_serialise_as_the_webview_reads_them() {
        assert_eq!(
            serde_json::to_value(ReadingStart::Unavailable {
                sentence: "Reading is not available: x.".to_string(),
                scope: ReadingScope::Deck,
            })
            .unwrap(),
            serde_json::json!({ "kind": "unavailable", "sentence": "Reading is not available: x.", "scope": "deck" })
        );
        assert_eq!(
            serde_json::to_value(ReadingStart::Unavailable {
                sentence: "y".to_string(),
                scope: ReadingScope::Agent,
            })
            .unwrap()["scope"],
            "agent"
        );
        assert_eq!(
            serde_json::to_value(ReadingStart::Gone).unwrap(),
            serde_json::json!({ "kind": "gone" })
        );
        assert_eq!(
            serde_json::to_value(ReadingStart::Busy {
                sentence: "z".to_string()
            })
            .unwrap(),
            serde_json::json!({ "kind": "busy", "sentence": "z" })
        );
        assert_eq!(
            serde_json::to_value(ReadingStart::Started { session: 3 }).unwrap(),
            serde_json::json!({ "kind": "started", "session": 3 })
        );
    }

    /// Scenario (decision 3 of 2026-10-09): two agents' starts overlap — the
    /// first one begins, the second one begins and is installed, then the
    /// first one answers. Both are installed and run side by side; neither
    /// start makes the other stale.
    #[test]
    fn voice_reading_overlapping_starts_for_two_agents_both_install() {
        let sessions = ReadingSessions::default();
        let first = sessions.begin();
        let (second, second_aborted, _) = held_session(&sessions);
        let installed = sessions.start(first, std::future::pending::<()>, Box::new(|| {}));
        let first = installed.expect("an earlier start still installs");
        assert_ne!(first, second);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(
            !second_aborted.load(Ordering::SeqCst),
            "the other agent's session was aborted"
        );
        assert_eq!(sessions.state().current.len(), 2);
    }

    /// Scenario (audit A3): an agent being read exits, so its session's
    /// events close and its task ends by itself. The session is taken out of
    /// the running set, both when it ends after being installed and when it
    /// ends before its start answered, and a later stop of it is a no-op.
    #[test]
    fn voice_reading_a_session_that_ends_by_itself_is_deregistered() {
        let sessions = ReadingSessions::default();
        let (close, closed) = tokio::sync::oneshot::channel::<()>();
        let id = sessions
            .start(
                sessions.begin(),
                move || async move {
                    let _ = closed.await;
                },
                Box::new(|| {}),
            )
            .expect("installed");
        assert!(sessions.state().current.contains_key(&id));
        close.send(()).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while sessions.state().current.contains_key(&id) {
            assert!(
                std::time::Instant::now() < until,
                "the ended session stayed registered"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        sessions.stop(id);

        // Ended before the start finished installing it: never installed.
        let quick = sessions
            .start(sessions.begin(), || async {}, Box::new(|| {}))
            .expect("a start with the switch on answers");
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let state = sessions.state();
            if !state.current.contains_key(&quick) && state.installing.is_empty() {
                assert!(state.ended_early.is_empty(), "nothing is left behind");
                break;
            }
            drop(state);
            assert!(
                std::time::Instant::now() < until,
                "the quick session stayed registered"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(sessions.state().current.is_empty());
    }

    /// Scenario (PR #1617 review): "reading on" is said with the opt-in on,
    /// and while the subscription is being confirmed the user turns Read turns
    /// aloud off. The opt-in read again just before installing refuses the
    /// session and drops the subscription; a save that turned it off makes
    /// the start stale even when that read came first.
    #[test]
    fn voice_reading_consent_revoked_while_starting_is_not_installed() {
        let (source, events) = tokio::sync::mpsc::channel::<voice::reading::TurnEvent>(1);
        let kept =
            reading_events_still_consented(true, events).expect("an opt-in still on installs");
        assert!(!source.is_closed());
        drop(kept);
        let (source, events) = tokio::sync::mpsc::channel::<voice::reading::TurnEvent>(1);
        assert!(reading_events_still_consented(false, events).is_err());
        assert!(source.is_closed(), "the subscription was not dropped");

        let sessions = ReadingSessions::default();
        let ticket = sessions.begin();
        sessions.end_unless_consented(&DesktopSettings::default());
        let spawned = Arc::new(AtomicBool::new(false));
        let ran = Arc::clone(&spawned);
        let refused = sessions.start(
            ticket,
            move || {
                ran.store(true, Ordering::SeqCst);
                async {}
            },
            Box::new(|| {}),
        );
        assert_eq!(refused, Err(StaleStart::Revoked));
        assert!(!spawned.load(Ordering::SeqCst));
        // A start that begins after the save is not stale.
        held_session(&sessions);
    }

    fn voice_listing(entries: usize) -> voice::VoiceDirectories {
        voice::VoiceDirectories {
            deck_id: "deck-0000000000000001".to_string(),
            path: "/home/dev".to_string(),
            has_parent: true,
            entries: (0..entries)
                .map(|index| voice::VoiceDirectoryEntry {
                    name: format!("dir-{index}"),
                    path: format!("/home/dev/dir-{index}"),
                })
                .collect(),
            paging: None,
        }
    }

    /// PRD #1223: a directory declaration as large as a deck can list is
    /// accepted, and one no real browser could have produced is refused.
    #[test]
    fn voice_directory_declarations_are_bounded() {
        assert!(validate_voice_directories(&voice_listing(0)).is_ok());
        assert!(validate_voice_directories(&voice_listing(MAX_VOICE_DIRECTORY_ENTRIES)).is_ok());
        assert!(
            validate_voice_directories(&voice_listing(MAX_VOICE_DIRECTORY_ENTRIES + 1)).is_err()
        );

        let mut long_name = voice_listing(1);
        long_name.entries[0].name = "x".repeat(MAX_VOICE_DIRECTORY_NAME_BYTES + 1);
        assert!(validate_voice_directories(&long_name).is_err());

        let mut long_path = voice_listing(1);
        long_path.path = "/".repeat(MAX_VOICE_DIRECTORY_PATH_BYTES + 1);
        assert!(validate_voice_directories(&long_path).is_err());

        let mut long_entry_path = voice_listing(1);
        long_entry_path.entries[0].path = "/".repeat(MAX_VOICE_DIRECTORY_PATH_BYTES + 1);
        assert!(validate_voice_directories(&long_entry_path).is_err());

        let mut long_deck = voice_listing(1);
        long_deck.deck_id = "d".repeat(MAX_VOICE_DECK_ID_BYTES + 1);
        assert!(validate_voice_directories(&long_deck).is_err());
    }

    /// PR #1451 round 3, change 4: a paged listing's other pages are part of
    /// the same declaration and bounded with it — together never more children
    /// than a deck lists, each name as short as an entry's, and a page counted
    /// from 1. The webview's shape parses; an unknown key does not.
    #[test]
    fn voice_paged_declarations_are_bounded_and_webview_shaped() {
        let parsed: voice::VoiceDirectories = serde_json::from_value(serde_json::json!({
            "deckId": "deck-1",
            "path": "/home/dev",
            "hasParent": true,
            "entries": [{ "name": "a", "path": "/home/dev/a" }],
            "paging": { "page": 1, "elsewhere": [{ "name": "docs", "page": 3 }] },
        }))
        .expect("parses");
        assert!(validate_voice_directories(&parsed).is_ok());
        assert!(
            serde_json::from_value::<voice::VoiceDirectories>(serde_json::json!({
                "deckId": "deck-1", "path": "/home/dev", "hasParent": true, "entries": [],
                "paging": { "page": 1, "elsewhere": [], "extra": true },
            }))
            .is_err()
        );
        let off_page = |count: usize, name: &str, page: u32| {
            let mut listing = voice_listing(1);
            listing.paging = Some(voice::VoicePaging {
                page: 1,
                elsewhere: (0..count)
                    .map(|_| voice::VoiceOffPage {
                        name: name.to_string(),
                        page,
                    })
                    .collect(),
            });
            listing
        };
        assert!(
            validate_voice_directories(&off_page(MAX_VOICE_DIRECTORY_ENTRIES - 1, "d", 2)).is_ok()
        );
        assert!(
            validate_voice_directories(&off_page(MAX_VOICE_DIRECTORY_ENTRIES, "d", 2)).is_err()
        );
        assert!(
            validate_voice_directories(&off_page(
                1,
                &"x".repeat(MAX_VOICE_DIRECTORY_NAME_BYTES + 1),
                2
            ))
            .is_err()
        );
        assert!(validate_voice_directories(&off_page(1, "d", 0)).is_err());
        let mut no_page = off_page(1, "d", 2);
        no_page.paging.as_mut().expect("paged").page = 0;
        assert!(validate_voice_directories(&no_page).is_err());

        let form = |count: usize| voice::VoiceNewAgent {
            form: Some(voice::VoiceNewAgentForm {
                deck_id: "deck-1".to_string(),
                path: "/home/dev".to_string(),
                modes: Vec::new(),
                agent_types: Vec::new(),
                withheld_modes: Vec::new(),
                mode_paging: Some(voice::VoicePaging {
                    page: 1,
                    elsewhere: (0..count)
                        .map(|_| voice::VoiceOffPage {
                            name: "Orch: x".to_string(),
                            page: 2,
                        })
                        .collect(),
                }),
            }),
        };
        assert!(validate_voice_new_agent(&form(MAX_VOICE_FORM_CHOICES)).is_ok());
        assert!(validate_voice_new_agent(&form(MAX_VOICE_FORM_CHOICES + 1)).is_err());
    }

    /// PRD #1223: a New agent form declaration is bounded like a listing —
    /// a real form's closed sets are accepted, a payload is refused.
    #[test]
    fn voice_new_agent_declarations_are_bounded_and_webview_shaped() {
        let parsed: voice::VoiceNewAgent = serde_json::from_value(serde_json::json!({
            "form": {
                "deckId": "deck-1",
                "path": "/home/dev/code",
                "modes": [{ "id": "none", "label": "No mode" }],
                "agentTypes": [{ "id": "claude", "label": "Claude Code" }],
            },
        }))
        .expect("parses");
        assert!(validate_voice_new_agent(&parsed).is_ok());
        let open_without_form: voice::VoiceNewAgent =
            serde_json::from_value(serde_json::json!({})).expect("a dialog with no live form");
        assert!(open_without_form.form.is_none());
        assert!(
            serde_json::from_value::<voice::VoiceNewAgent>(serde_json::json!({ "command": "rm" }))
                .is_err(),
            "nothing the declaration does not name"
        );

        let mut many = parsed.clone();
        let form = many.form.as_mut().expect("a form");
        form.modes = (0..=MAX_VOICE_FORM_CHOICES)
            .map(|index| voice::VoiceChoice {
                id: format!("mode-{index}"),
                label: format!("mode {index}"),
            })
            .collect();
        assert!(validate_voice_new_agent(&many).is_err());

        let mut long = parsed.clone();
        long.form.as_mut().expect("a form").agent_types[0].label =
            "x".repeat(MAX_VOICE_FORM_CHOICE_BYTES + 1);
        assert!(validate_voice_new_agent(&long).is_err());

        let mut long_path = parsed;
        long_path.form.as_mut().expect("a form").path =
            "/".repeat(MAX_VOICE_DIRECTORY_PATH_BYTES + 1);
        assert!(validate_voice_new_agent(&long_path).is_err());
    }

    /// Scenario: the user adds a deck `new-box` in Settings → Decks and says
    /// "switch deck to the new box" before the write reaches disk. The Deck
    /// selector's section arrives with the utterance in the webview's own
    /// shape, and the switch resolves against THAT list — the new row is a
    /// deck voice can name and maps to its selector token — rather than
    /// against `desktop.toml`, which does not have it yet (Qodo on PR #1340).
    /// A row the settings schema refuses is refused at the boundary; a section
    /// with more rows than voice takes adds none of them.
    #[test]
    fn selector_voice_decks_come_from_the_section_the_webview_sends() {
        use crate::settings::EndpointSettings;

        let sent: EndpointSettings = serde_json::from_value(serde_json::json!({
            "remote": [{ "id": "newbox01", "host": "new-box", "port": 22, "socket": "/run/deck.sock" }],
            "selection": "local",
        }))
        .expect("the webview's EndpointSettingsDto parses");
        assert_eq!(selector_rows_beyond_voice(Some(&sent)), None);

        let mut decks = voice_decks(&[], None, None);
        let selections = selector_voice_decks(Some(&sent), &mut decks, None);
        let new_box = decks
            .iter()
            .find(|deck| deck.label == "new-box")
            .expect("the unflushed deck is one voice can name");
        assert_eq!(
            selections
                .get(&new_box.id)
                .map(|selection| selection.token.as_str()),
            Some("newbox01")
        );

        let row = |index: usize| serde_json::json!({ "id": format!("row{index:08}"), "host": "box", "port": 22 });
        let oversized: EndpointSettings = serde_json::from_value(serde_json::json!({
            "remote": (0..=MAX_VOICE_SELECTOR_ROWS).map(row).collect::<Vec<_>>(),
            "selection": "local",
        }))
        .expect("parses; the schema caps no row count");
        let mut decks = voice_decks(&[], None, None);
        let selections = selector_voice_decks(Some(&oversized), &mut decks, None);
        assert_eq!(
            decks
                .iter()
                .map(|deck| deck.label.as_str())
                .collect::<Vec<_>>(),
            ["Local daemon", "All daemons"],
            "an oversized section adds no remote deck to what voice resolves against"
        );
        assert_eq!(
            selections
                .get(&decks[0].id)
                .map(|selection| selection.token.as_str()),
            Some("local")
        );

        assert!(
            serde_json::from_value::<EndpointSettings>(serde_json::json!({
                "remote": [{ "id": "evil01", "host": "-oProxyCommand=x", "port": 22 }],
                "selection": "local",
            }))
            .is_err(),
            "a row the settings schema refuses never reaches the resolver"
        );
    }

    /// A Deck selector section with one row more than voice takes: a build box
    /// first, then plain boxes.
    fn oversized_selector_section() -> crate::settings::EndpointSettings {
        let row = |index: usize| {
            let host = if index == 0 {
                "build-box".to_string()
            } else {
                format!("box{index}")
            };
            serde_json::json!({ "id": format!("row{index:08}"), "host": host, "port": 22, "socket": "/run/deck.sock" })
        };
        serde_json::from_value(serde_json::json!({
            "remote": (0..=MAX_VOICE_SELECTOR_ROWS).map(row).collect::<Vec<_>>(),
            "selection": "local",
        }))
        .expect("parses; the schema caps no row count")
    }

    async fn resolve_with_section(
        endpoints: &crate::settings::EndpointSettings,
        said: &str,
        answer: voice::IntentAnswer,
    ) -> Result<voice::VoiceResult, String> {
        let resolver = voice::StubResolver::new().answering(said, answer);
        resolve_declared_utterance(
            &resolver,
            voice::Screen::Overview,
            &[],
            None,
            &[],
            VoiceDeclaration {
                directories: None,
                new_agent: None,
                deck_step: None,
                endpoints: Some(endpoints),
                dictation: None,
                reading: voice::VoiceReadingState::default(),
                dashboard: None,
                other_agents: &[],
            },
            voice::Transcript::new(said),
            crate::settings::LabelSharing::Shared,
            true,
        )
        .await
    }

    /// A [`voice::StubResolver`] that also keeps what each command call was
    /// SENT — the trusted half of the request, as the Commands backend reads
    /// it ([`voice::prompt::commands_state`]) — so a test can assert on what
    /// would leave the machine. Meaning votes go to the stub, which records
    /// their bodies itself.
    struct RecordingCommands {
        stub: voice::StubResolver,
        sent: std::sync::Mutex<Vec<serde_json::Value>>,
    }

    impl voice::IntentResolver for RecordingCommands {
        fn resolve<'a>(
            &'a self,
            request: voice::IntentRequest<'a>,
        ) -> voice::resolver::ResolveFuture<'a> {
            self.sent
                .lock()
                .expect("unpoisoned")
                .push(voice::prompt::commands_state(&request));
            self.stub.resolve(request)
        }

        fn judge_meaning<'a>(
            &'a self,
            request: voice::MeaningRequest<'a>,
        ) -> voice::resolver::MeaningFuture<'a> {
            self.stub.judge_meaning(request)
        }

        fn backend_name(&self) -> &'static str {
            "stub"
        }
    }

    /// One utterance said on the agent dashboard, through the seam
    /// `desktop_voice_resolve` answers with, in a window that does or does not
    /// show the Fleet view; with the outcome, every command call's trusted
    /// request and every meaning vote's body, serialized.
    async fn resolve_on_dashboard(
        said: &str,
        answer: voice::IntentAnswer,
        show_fleet_view: bool,
    ) -> (voice::VoiceOutcome, Vec<String>) {
        let resolver = RecordingCommands {
            stub: voice::StubResolver::new().answering(said, answer),
            sent: std::sync::Mutex::new(Vec::new()),
        };
        let result = resolve_declared_utterance(
            &resolver,
            voice::Screen::Overview,
            &[],
            None,
            &[],
            VoiceDeclaration {
                directories: None,
                new_agent: None,
                deck_step: None,
                endpoints: None,
                dictation: None,
                reading: voice::VoiceReadingState::default(),
                dashboard: None,
                other_agents: &[],
            },
            voice::Transcript::new(said),
            crate::settings::LabelSharing::Shared,
            show_fleet_view,
        )
        .await
        .expect("resolves");
        let mut sent: Vec<String> = resolver
            .sent
            .lock()
            .expect("unpoisoned")
            .iter()
            .map(serde_json::Value::to_string)
            .collect();
        assert!(!sent.is_empty(), "the Commands backend was asked");
        sent.extend(
            resolver
                .stub
                .meaning_requests()
                .into_iter()
                .flat_map(|recorded| recorded.bodies),
        );
        (result.outcome, sent)
    }

    /// Scenario (PRD #2557, round 18): with the experimental flag off, the
    /// voice discovery overlay on the agent dashboard lists none of the Fleet
    /// view's seven commands, and the view switch's description names only the
    /// table and the cards. The control: with the flag on, all seven are listed
    /// and callable there, and the view switch names the fleet.
    #[test]
    fn voice_discovery_offers_the_fleet_view_only_while_it_is_shown() {
        let discovered = |show_fleet_view: bool| {
            voice_discovery(
                voice::Screen::Overview,
                None,
                None,
                crate::settings::LabelSharing::Shared,
                show_fleet_view,
            )
        };
        let overview_mode = |commands: &[voice::AnnotatedCommand]| {
            commands
                .iter()
                .find(|command| command.id == "set_overview_mode")
                .expect("the view switch is listed")
                .description
                .clone()
        };

        let hidden = discovered(false);
        let listed: Vec<&str> = hidden.iter().map(|command| command.id.as_str()).collect();
        for id in voice::FLEET_VIEW_ROWS {
            assert!(!listed.contains(&id), "{id} is listed with the flag off");
        }
        assert!(
            !overview_mode(&hidden).to_lowercase().contains("fleet"),
            "{}",
            overview_mode(&hidden)
        );

        let shown = discovered(true);
        for id in voice::FLEET_VIEW_ROWS {
            let command = shown
                .iter()
                .find(|command| command.id == id)
                .unwrap_or_else(|| panic!("{id} is listed with the flag on"));
            assert!(command.callable, "{id} is callable on the dashboard");
        }
        assert!(overview_mode(&shown).contains("the fleet"));
    }

    /// Scenario (PRD #2557, round 18): with the experimental flag off, an
    /// utterance on the agent dashboard sends the Commands backend and the
    /// meaning check none of the Fleet view's commands and no word of the
    /// fleet. The control: with the flag on, every one is sent, callable.
    #[tokio::test]
    async fn voice_resolve_sends_the_fleet_view_only_while_it_is_shown() {
        let said = "please do the usual thing";
        let answer = || voice::IntentAnswer::new("filter_needs_you_cards");

        // Not "no `fleet` anywhere": `open_overview` has said "the whole
        // fleet" (every agent) since before the Fleet view existed.
        let (_, hidden) = resolve_on_dashboard(said, answer(), false).await;
        for body in &hidden {
            for id in voice::FLEET_VIEW_ROWS {
                assert!(!body.contains(id), "the flag-off request sends {id}");
            }
            for words in ["Fleet view", "the fleet (", "\"fleet\""] {
                assert!(!body.contains(words), "the flag-off request says {words}");
            }
        }
        let commands: serde_json::Value =
            serde_json::from_str(&hidden[0]).expect("the trusted half is JSON");
        let switch = commands["commands"]
            .as_array()
            .expect("a command list")
            .iter()
            .find(|command| command["id"] == "set_overview_mode")
            .expect("the view switch is sent");
        let description = switch["description"].as_str().expect("a description");
        assert!(
            !description.to_lowercase().contains("fleet"),
            "{description}"
        );

        let (_, shown) = resolve_on_dashboard(said, answer(), true).await;
        let commands: serde_json::Value =
            serde_json::from_str(&shown[0]).expect("the trusted half is JSON");
        let commands = commands["commands"].as_array().expect("a command list");
        for id in voice::FLEET_VIEW_ROWS {
            let command = commands
                .iter()
                .find(|command| command["id"] == id)
                .unwrap_or_else(|| panic!("{id} is sent with the flag on"));
            assert_eq!(command["callable"], true, "{id}");
        }
    }

    /// Scenario (PRD #2557, round 18): the Commands backend picks the
    /// dashboard's view switch without a view. With the flag off the
    /// clarification asks "the table or the cards", naming no fleet; with it on
    /// it asks "the table, the cards or the fleet". And "show the fleet view"
    /// resolved to the fleet switches nothing with the flag off — no view of
    /// the dashboard matches — while with it on it dispatches the switch.
    #[tokio::test]
    async fn voice_overview_mode_names_the_fleet_only_while_it_is_shown() {
        let said = "change how the dashboard looks";
        let unsaid = || voice::IntentAnswer::new("set_overview_mode");
        let (hidden, _) = resolve_on_dashboard(said, unsaid(), false).await;
        assert!(
            matches!(hidden, voice::VoiceOutcome::ParamMissing { .. }),
            "{hidden:?}"
        );
        assert!(
            hidden
                .sentence()
                .contains("I could not tell whether you wanted the table or the cards"),
            "{}",
            hidden.sentence()
        );
        assert!(!hidden.sentence().to_lowercase().contains("fleet"));
        let (shown, _) = resolve_on_dashboard(said, unsaid(), true).await;
        assert!(
            shown
                .sentence()
                .contains("I could not tell whether you wanted the table, the cards or the fleet"),
            "{}",
            shown.sentence()
        );

        let said = "show the fleet view";
        let fleet = || voice::IntentAnswer::new("set_overview_mode").with_param("view", "fleet");
        let (hidden, _) = resolve_on_dashboard(said, fleet(), false).await;
        assert!(
            matches!(hidden, voice::VoiceOutcome::ParamUnresolved { .. }),
            "{hidden:?}"
        );
        let (shown, _) = resolve_on_dashboard(said, fleet(), true).await;
        assert!(
            matches!(shown, voice::VoiceOutcome::Dispatch { .. }),
            "{shown:?}"
        );
    }

    /// Scenario (issue #1491): the Daemon selector is on This machine with two
    /// daemons configured, and the user says "select all daemons" — or
    /// "switch to all daemons", "show all daemons", "switch daemon to all".
    /// Each is a switch to the selector's All daemons entry, carrying the token
    /// clicking that entry stores. The control: "switch daemon to build box"
    /// still switches to that one daemon.
    #[tokio::test]
    async fn saying_all_daemons_switches_the_selector_to_all_daemons() {
        let section: crate::settings::EndpointSettings = serde_json::from_value(serde_json::json!({
            "remote": [
                { "id": "rowbuild", "host": "build-box", "port": 22, "socket": "/run/deck.sock" },
                { "id": "rowstage", "host": "staging-box", "port": 22, "socket": "/run/deck.sock" },
            ],
            "selection": "local",
        }))
        .expect("parses");
        let switched_to = |result: &voice::VoiceResult| match &result.outcome {
            voice::VoiceOutcome::Dispatch {
                invoke,
                params,
                sentence,
                ..
            } if invoke == "switchDeck" => Some((
                params[0].value.clone(),
                params[0].deck_identity.is_some(),
                sentence.clone(),
            )),
            _ => None,
        };
        for (said, deck) in [
            ("select all daemons", "all daemons"),
            ("switch to all daemons", "all daemons"),
            ("show all daemons", "all daemons"),
            ("switch daemon to all", "all"),
        ] {
            let result = resolve_with_section(
                &section,
                said,
                voice::IntentAnswer::new("switch_deck").with_param("deck", deck),
            )
            .await
            .expect("resolves");
            assert_eq!(
                switched_to(&result),
                Some((
                    crate::settings::ALL_SELECTION_TOKEN.to_string(),
                    false,
                    "Showing All daemons.".to_string()
                )),
                "{said:?}: {:?}",
                result.outcome
            );
        }

        let control = resolve_with_section(
            &section,
            "switch daemon to build box",
            voice::IntentAnswer::new("switch_deck").with_param("deck", "build box"),
        )
        .await
        .expect("resolves");
        assert_eq!(
            switched_to(&control).map(|(token, identity, _)| (token, identity)),
            Some(("rowbuild".to_string(), true)),
            "{:?}",
            control.outcome
        );

        // All daemons is a selection, not a daemon a new agent can start on:
        // named for the New agent dialog, it is refused with that reason.
        let mut decks = voice_decks(&[], None, None);
        selector_voice_decks(Some(&section), &mut decks, None);
        let said = "new agent on all daemons";
        let resolver = voice::StubResolver::new().answering(
            said,
            voice::IntentAnswer::new("open_new_agent").with_param("deck", "all daemons"),
        );
        let refused = voice::handle_utterance(
            &resolver,
            voice::table(),
            voice::Screen::Overview,
            &[],
            &decks,
            None,
            None,
            voice::Transcript::new(said),
        )
        .await
        .outcome;
        assert!(
            refused.sentence().contains(&format!(
                "\u{201c}All daemons\u{201d} can't take a new agent: {}",
                voice::DECK_IS_EVERY_DAEMON
            )),
            "{refused:?}"
        );
    }

    /// Scenario: remote daemons are named `minipc` and `inmotion`, and the
    /// transcriber writes what the user said the way speech-to-text does:
    /// "Select mini PC, Demon." (the one-word name split in two, a comma, and
    /// "daemon" heard as its homophone) and "Switch to InMotionDeck" (the word
    /// "deck" glued onto the name). The model answers with the listed daemon
    /// the user meant, and the selector switches to it — the user's words are
    /// not held against that answer (issue #1491). The controls: each name
    /// said as configured switches too.
    #[tokio::test]
    async fn a_switch_reaches_a_daemon_however_the_transcript_spells_its_name() {
        let section: crate::settings::EndpointSettings = serde_json::from_value(serde_json::json!({
            "remote": [
                { "id": "rowminipc", "host": "10.0.0.7", "port": 22, "socket": "/run/deck.sock", "name": "minipc" },
                { "id": "rowinmotion", "host": "10.0.0.8", "port": 22, "socket": "/run/deck.sock", "name": "inmotion" },
                { "id": "rowbuild", "host": "build-box", "port": 22, "socket": "/run/deck.sock" },
            ],
            "selection": "local",
        }))
        .expect("parses");
        let switched_to = |result: &voice::VoiceResult| match &result.outcome {
            voice::VoiceOutcome::Dispatch { invoke, params, .. } if invoke == "switchDeck" => {
                Some(params[0].value.clone())
            }
            _ => None,
        };
        for (said, deck, row) in [
            ("Select mini PC, Demon.", "minipc", "rowminipc"),
            ("Demon mini PC.", "minipc", "rowminipc"),
            ("switch daemon to minipc", "minipc", "rowminipc"),
            ("Switch to InMotionDeck", "inmotion", "rowinmotion"),
            ("Switch to InMotionDaemon.", "inmotion", "rowinmotion"),
            ("switch to the inmotion deck", "inmotion", "rowinmotion"),
        ] {
            let result = resolve_with_section(
                &section,
                said,
                voice::IntentAnswer::new("switch_deck").with_param("deck", deck),
            )
            .await
            .expect("resolves");
            assert_eq!(
                switched_to(&result).as_deref(),
                Some(row),
                "{said:?}: {:?}",
                result.outcome
            );
        }
    }

    /// Scenario: the Deck selector lists a build box and a staging box, and
    /// the user says "switch deck to the box", which the model answers with
    /// "box" — a name both decks answer to. The tie is
    /// offered with each deck's selector token; "two" answers it with the
    /// staging row, and once that row is gone from Settings the same answer
    /// is refused rather than switching to whatever the second deck is now.
    #[tokio::test]
    async fn a_switch_choice_is_answered_against_the_selector_tokens() {
        let section = |hosts: &[(&str, &str)]| -> crate::settings::EndpointSettings {
            serde_json::from_value(serde_json::json!({
                "remote": hosts
                    .iter()
                    .map(|(id, host)| serde_json::json!({ "id": id, "host": host, "port": 22 }))
                    .collect::<Vec<_>>(),
                "selection": "local",
            }))
            .expect("parses")
        };
        let both = section(&[("rowbuild", "build-box"), ("rowstage", "staging-box")]);
        let said = "switch deck to the box";
        let result = resolve_with_section(
            &both,
            said,
            voice::IntentAnswer::new("switch_deck").with_param("deck", "box"),
        )
        .await
        .expect("resolves");
        let voice::VoiceOutcome::ParamAmbiguous { candidates, .. } = &result.outcome else {
            panic!("a choice: {:?}", result.outcome);
        };
        assert_eq!(
            candidates
                .iter()
                .map(|candidate| candidate.value.as_str())
                .collect::<Vec<_>>(),
            ["rowbuild", "rowstage"]
        );
        let declared = |endpoints| VoiceDeclaration {
            directories: None,
            new_agent: None,
            deck_step: None,
            endpoints: Some(endpoints),
            dictation: None,
            reading: voice::VoiceReadingState::default(),
            dashboard: None,
            other_agents: &[],
        };
        assert_eq!(
            answer_declared_choice(
                "two",
                "switch_deck",
                candidates,
                &[],
                None,
                &[],
                declared(&both)
            ),
            voice::ChoiceAnswer::Selected(candidates[1].clone())
        );
        let without_staging = section(&[("rowbuild", "build-box")]);
        assert_eq!(
            answer_declared_choice(
                "two",
                "switch_deck",
                candidates,
                &[],
                None,
                &[],
                declared(&without_staging)
            ),
            voice::ChoiceAnswer::Refused
        );
    }

    /// Scenario: the user keeps more remote decks in Settings than voice takes
    /// as switch targets, and says "show everything". The Deck selector's
    /// section rides along with the utterance as always, and the overview
    /// still opens — the section's size is no reason to refuse a command that
    /// never reads it (Qodo on PR #1340).
    #[tokio::test]
    async fn oversized_selector_section_still_dispatches_other_commands() {
        let section = oversized_selector_section();
        let result = resolve_with_section(
            &section,
            "show everything",
            voice::IntentAnswer::new("open_overview"),
        )
        .await
        .expect("an oversized section does not fail the utterance");
        assert!(
            matches!(&result.outcome, voice::VoiceOutcome::Dispatch { invoke, .. }
                if invoke == "openOverview"),
            "{:?}",
            result.outcome
        );
    }

    /// Scenario: with that same oversized Deck selector, the user says "switch
    /// deck to the build box", a row voice therefore does not reach. The switch
    /// is refused with a sentence saying why — the selector lists more decks
    /// than voice resolves a switch against, so choose it there — rather than
    /// a bare "no deck matches". "Switch deck to local" still switches.
    #[tokio::test]
    async fn oversized_selector_section_refuses_a_switch_beyond_it_honestly() {
        let section = oversized_selector_section();
        let said = "switch deck to the build box";
        let result = resolve_with_section(
            &section,
            said,
            voice::IntentAnswer::new("switch_deck").with_param("deck", "build box"),
        )
        .await
        .expect("an oversized section does not fail the utterance");
        let voice::VoiceOutcome::ParamUnresolved {
            action, sentence, ..
        } = &result.outcome
        else {
            panic!("a refusal: {:?}", result.outcome);
        };
        assert_eq!(action, "switch_deck");
        let listed = (MAX_VOICE_SELECTOR_ROWS + 1).to_string();
        assert!(
            sentence.contains("Daemon selector")
                && sentence.contains(&listed)
                && sentence.contains(&MAX_VOICE_SELECTOR_ROWS.to_string()),
            "{sentence}"
        );

        let said = "switch deck to local";
        let result = resolve_with_section(
            &section,
            said,
            voice::IntentAnswer::new("switch_deck").with_param("deck", "local"),
        )
        .await
        .expect("resolves");
        assert!(
            matches!(&result.outcome, voice::VoiceOutcome::Dispatch { params, .. }
                if params[0].value == "local"),
            "{:?}",
            result.outcome
        );
    }

    /// Scenario: the app shows the local deck (a single-deck selection, so it
    /// observes only that one) and Settings holds a connectable build box,
    /// reached with an SSH key through a jump host, and a new box with no
    /// socket path yet. Voice's decks gain both — keyed the
    /// way the fleet keys them and unable to take a new agent, for the reason
    /// that fits each — and every deck maps to the token the Deck selector
    /// stores for it. "Switch deck to the build box" then dispatches that
    /// row's token, which is what the selector's write takes.
    #[tokio::test]
    async fn selector_voice_decks_add_the_decks_the_selector_lists() {
        use crate::settings::{EndpointId, EndpointSettings, RemoteEndpointSettings, Selection};
        use dot_agent_deck::daemon_client::Endpoint;
        use dot_agent_deck::remote_tunnel::{HostAlias, Hostname, KeyPath, RemoteSocketPath};

        let row = |id: &str, host: &str, socket: bool| {
            let mut row = RemoteEndpointSettings::new(
                EndpointId::parse(id).expect("a valid id"),
                Hostname::parse(host).expect("a valid host"),
            );
            if socket {
                row.socket = Some(RemoteSocketPath::parse("/run/deck.sock").expect("a path"));
            }
            row
        };
        let mut build_box = row("buildbox01", "build-box", true);
        build_box.identity = Some(KeyPath::parse("~/.ssh/id_ed25519").expect("a key path"));
        build_box.jump = Some(HostAlias::parse("bastion").expect("a jump alias"));
        let endpoints = EndpointSettings {
            remote: vec![build_box, row("newbox01", "new-box", false)],
            selection: Selection::Local,
        };
        let build_key = crate::dto::deck_wire_id(&Endpoint::Remote(
            endpoints.remote[0].endpoint().expect("connectable"),
        ));
        let local_key = crate::dto::deck_wire_id(&crate::local_deck::local_endpoint());
        let observed = [crate::dto::ObservedDeckDto {
            deck_id: local_key.clone(),
            label: "/run/deck.sock".to_string(),
            deck_kind: "local",
            name: None,
        }];
        let step: Vec<voice::VoiceDeckChoice> =
            serde_json::from_value(serde_json::json!([{ "deckId": local_key }]))
                .expect("the webview's shape parses");

        let mut decks = voice_decks(&observed, Some(&step), None);
        let selections = selector_voice_decks(Some(&endpoints), &mut decks, Some(&step));
        let find = |id: &str| decks.iter().find(|deck| deck.id == id).expect("listed");
        assert_eq!(decks.len(), 4, "{decks:?}");
        // Issue #1491: the selector's All daemons entry, switchable and never
        // a deck a new agent can start on.
        assert_eq!(find(voice::ALL_DECKS_ID).label, "All daemons");
        assert_eq!(
            find(voice::ALL_DECKS_ID).unavailable.as_deref(),
            Some(voice::DECK_IS_EVERY_DAEMON)
        );
        assert_eq!(
            find(&local_key).unavailable,
            None,
            "the observed deck keeps its step"
        );
        assert_eq!(
            find(&build_key).unavailable.as_deref(),
            Some(voice::DECK_NOT_CONNECTED)
        );
        assert_eq!(find(&build_key).label, "build-box");
        assert_eq!(
            find("unconfigured-newbox01").unavailable.as_deref(),
            Some(voice::DECK_NO_ADDRESS)
        );
        let token = |key: &str| {
            selections
                .get(key)
                .map(|selection| selection.token.as_str())
        };
        assert_eq!(token(&local_key), Some("local"));
        assert_eq!(token(&build_key), Some("buildbox01"));
        assert_eq!(token("unconfigured-newbox01"), Some("newbox01"));
        assert_eq!(token(voice::ALL_DECKS_ID), Some("all"));
        assert_eq!(selections[voice::ALL_DECKS_ID].identity, None);
        assert_eq!(
            selections[&local_key].identity, None,
            "local has no address"
        );
        assert_eq!(
            selections[&build_key].identity,
            Some(voice::VoiceDeckIdentity {
                host: "build-box".to_string(),
                user: None,
                port: 22,
                socket: Some("/run/deck.sock".to_string()),
                identity: Some("~/.ssh/id_ed25519".to_string()),
                jump: Some("bastion".to_string()),
            }),
            "the key and the jump host are part of the address"
        );
        // The address is the row less its id and its name — the set the
        // webview's `REMOTE_ADDRESS_FIELDS` names — so a field added to the
        // row without one here reddens this rather than slipping past the
        // rebind guard. The name is not part of the address: a rename keeps
        // the deck the token names (issue #1426) — nor is `name_digest`, which
        // only fingerprints a stored name the rule refuses.
        let keys = |value: serde_json::Value| {
            let mut keys: Vec<String> = value
                .as_object()
                .expect("an object")
                .keys()
                .cloned()
                .collect();
            keys.sort();
            keys
        };
        let every_field = voice::VoiceDeckIdentity {
            host: "h".to_string(),
            user: Some("u".to_string()),
            port: 22,
            socket: Some("/s".to_string()),
            identity: Some("~/k".to_string()),
            jump: Some("j".to_string()),
        };
        let mut row_fields = keys(serde_json::to_value(&endpoints.remote[0]).expect("serializes"));
        row_fields.retain(|field| !["id", "name", "name_digest"].contains(&field.as_str()));
        assert_eq!(
            keys(serde_json::to_value(&every_field).expect("serializes")),
            row_fields
        );
        assert_eq!(
            selections["unconfigured-newbox01"]
                .identity
                .as_ref()
                .map(|identity| identity.socket.clone()),
            Some(None),
            "a row with no socket still has an address to compare"
        );

        let said = "switch deck to the build box";
        let resolver = voice::StubResolver::new().answering(
            said,
            voice::IntentAnswer::new("switch_deck").with_param("deck", "build box"),
        );
        let mut result = voice::handle_utterance(
            &resolver,
            voice::table(),
            voice::Screen::Overview,
            &[],
            &decks,
            None,
            None,
            voice::Transcript::new(said),
        )
        .await;
        voice::address_deck_switch(&mut result.outcome, |id| selections.get(id).cloned());
        assert!(
            matches!(&result.outcome, voice::VoiceOutcome::Dispatch { invoke, params, .. }
                if invoke == "switchDeck" && params[0].value == "buildbox01"
                    && params[0].deck_identity.as_ref().map(|identity| identity.host.as_str())
                        == Some("build-box")),
            "{:?}",
            result.outcome
        );
    }

    /// Scenario (PRD #2374, PR #2378 review): the agents the app showed for
    /// each deck are what voice reaches on the other daemons — every observed
    /// deck but the selected one, in the observed order, none with no agents
    /// and none whose last snapshot was not connected; and nothing at all with
    /// one deck observed.
    #[test]
    fn voice_reaches_the_agents_the_app_showed_on_the_other_daemons() {
        let observed = |id: &str| crate::dto::ObservedDeckDto {
            deck_id: id.to_string(),
            label: id.to_string(),
            deck_kind: "remote",
            name: None,
        };
        let fleet = [
            observed("deck-a"),
            observed("deck-b"),
            observed("deck-c"),
            observed("deck-d"),
        ];
        let shown = std::sync::Mutex::new(HashMap::new());
        let coder = [voice::fixtures::agent("1", Some("Coder"), "claude_code")];
        record_shown_agents(&shown, "deck-a", true, &coder);
        record_shown_agents(&shown, "deck-b", true, &coder);
        record_shown_agents(&shown, "deck-c", true, &[]);
        record_shown_agents(&shown, "deck-d", true, &coder);
        record_shown_agents(&shown, "deck-d", false, &coder);
        let reached = other_deck_agents(&shown, &fleet, "deck-a");
        let ids: Vec<&str> = reached.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["deck-b"]);
        assert_eq!(reached[0].1[0].id, "1");
        assert!(other_deck_agents(&shown, &fleet[..1], "deck-a").is_empty());
    }

    /// Scenario: the webview declares the New agent dialog's deck step with an
    /// utterance — one deck eligible, one disabled with the reason the step
    /// shows — and the fleet has a third deck the step does not list. Voice's
    /// decks keep the declared reason word for word, take the unlisted deck as
    /// not yet reported, and with no declaration treat every deck as eligible.
    /// An oversized or unknown-shaped declaration is refused.
    /// Issue #1426: a remote deck the shared deck list names is called by that
    /// name — from the observed fleet and from the selector's rows alike — and
    /// keeps its address to be found by; one with no usable name is called by
    /// its address, as before.
    #[test]
    fn voice_decks_call_a_named_remote_deck_by_its_name() {
        use crate::settings::{EndpointId, EndpointSettings, RemoteEndpointSettings, Selection};
        use dot_agent_deck::deck_list::DeckName;
        use dot_agent_deck::remote_tunnel::Hostname;

        let observed = [
            crate::dto::ObservedDeckDto {
                deck_id: "deck-local".to_string(),
                label: "/run/deck.sock".to_string(),
                deck_kind: "local",
                name: None,
            },
            crate::dto::ObservedDeckDto {
                deck_id: "deck-prod".to_string(),
                label: "deploy@build-box".to_string(),
                deck_kind: "remote",
                name: Some("production".to_string()),
            },
            crate::dto::ObservedDeckDto {
                deck_id: "deck-plain".to_string(),
                label: "ops@plain".to_string(),
                deck_kind: "remote",
                name: None,
            },
        ];
        let mut decks = voice_decks(&observed, None, None);
        let called: Vec<(&str, Option<&str>)> = decks
            .iter()
            .map(|deck| (deck.label.as_str(), deck.address.as_deref()))
            .collect();
        assert_eq!(
            called,
            [
                ("Local daemon", None),
                ("production", Some("deploy@build-box")),
                ("ops@plain", None),
            ]
        );

        let mut row = RemoteEndpointSettings::new(
            EndpointId::parse("lab0000000000001").unwrap(),
            Hostname::parse("lab.example.com").unwrap(),
        );
        row.name = Some(DeckName::parse("bench").unwrap());
        let endpoints = EndpointSettings {
            remote: vec![row],
            selection: Selection::Local,
        };
        let selections = selector_voice_decks(Some(&endpoints), &mut decks, None);
        let bench = decks
            .iter()
            .find(|deck| deck.label == "bench")
            .expect("the selector's named row is listed by its name");
        assert_eq!(bench.address.as_deref(), Some("lab.example.com"));
        assert_eq!(selections[&bench.id].token, "lab0000000000001");
    }

    #[test]
    fn voice_decks_take_eligibility_from_the_declared_deck_step() {
        let observed =
            |deck_id: &str, label: &str, deck_kind: &'static str| crate::dto::ObservedDeckDto {
                deck_id: deck_id.to_string(),
                label: label.to_string(),
                deck_kind,
                name: None,
            };
        let fleet = [
            observed("deck-local", "/run/deck.sock", "local"),
            observed("deck-build", "deploy@build-box", "remote"),
            observed("deck-new", "ci@new-box", "remote"),
        ];
        let step: Vec<voice::VoiceDeckChoice> = serde_json::from_value(serde_json::json!([
            { "deckId": "deck-local" },
            { "deckId": "deck-build", "reason": "it is not connected" },
            { "deckId": "deck-elsewhere", "reason": "not in this fleet" },
        ]))
        .expect("the webview's shape parses");
        assert!(validate_voice_deck_step(&step).is_ok());

        let decks = voice_decks(&fleet, Some(&step), None);
        let unavailable = |id: &str| {
            decks
                .iter()
                .find(|deck| deck.id == id)
                .expect("an observed deck")
                .unavailable
                .clone()
        };
        assert_eq!(
            decks.len(),
            3,
            "the fleet, not the declaration, lists the decks"
        );
        assert_eq!(unavailable("deck-local"), None);
        assert_eq!(
            unavailable("deck-build").as_deref(),
            Some("it is not connected")
        );
        assert_eq!(
            unavailable("deck-new").as_deref(),
            Some(voice::DECK_NOT_REPORTED)
        );
        assert!(
            voice_decks(&fleet, None, None)
                .iter()
                .all(voice::VoiceDeck::eligible),
            "no declaration, no narrowing"
        );

        assert!(
            serde_json::from_value::<Vec<voice::VoiceDeckChoice>>(serde_json::json!([
                { "deckId": "deck-local", "eligible": true },
            ]))
            .is_err(),
            "nothing the declaration does not name"
        );
        let many: Vec<voice::VoiceDeckChoice> = (0..=MAX_VOICE_DECK_STEP_ROWS)
            .map(|index| voice::VoiceDeckChoice {
                deck_id: format!("deck-{index}"),
                reason: None,
            })
            .collect();
        assert!(validate_voice_deck_step(&many).is_err());
        let long_reason = [voice::VoiceDeckChoice {
            deck_id: "deck-local".to_string(),
            reason: Some("x".repeat(MAX_VOICE_DECK_REASON_BYTES + 1)),
        }];
        assert!(validate_voice_deck_step(&long_reason).is_err());
        let long_id = [voice::VoiceDeckChoice {
            deck_id: "d".repeat(MAX_VOICE_DECK_ID_BYTES + 1),
            reason: None,
        }];
        assert!(validate_voice_deck_step(&long_id).is_err());
    }

    /// PR #1451 round 3 — a numbered list is bounded like the listing it can
    /// carry: no more items than a listing, no name longer than any name.
    #[test]
    fn voice_numbered_lists_are_bounded() {
        let item = |label: String| voice::numbers::VoiceNumberedEntry {
            kind: voice::numbers::NumberedKind::Directory,
            value: format!("/home/{label}"),
            deck_id: None,
            label,
            names: Vec::new(),
        };
        let list = |entries| voice::numbers::VoiceNumberedList {
            generation: 1,
            sections: vec![voice::numbers::VoiceNumberedSection {
                kind: voice::numbers::SectionKind::Directory,
                entries,
            }],
        };
        let fits = list(
            (0..MAX_VOICE_NUMBERED_ENTRIES)
                .map(|at| item(format!("d{at}")))
                .collect(),
        );
        assert!(validate_voice_numbered(&fits).is_ok());
        let many = list(
            (0..=MAX_VOICE_NUMBERED_ENTRIES)
                .map(|at| item(format!("d{at}")))
                .collect(),
        );
        assert!(validate_voice_numbered(&many).is_err());
        assert!(
            validate_voice_numbered(&list(vec![item(
                "x".repeat(MAX_VOICE_CHOICE_TEXT_BYTES + 1)
            )]))
            .is_err()
        );
        let mut named = item("docs".to_string());
        named.names = vec!["n".to_string(); MAX_VOICE_NUMBERED_NAMES + 1];
        assert!(validate_voice_numbered(&list(vec![named])).is_err());
        // The bound is on every section together, and on how many there are.
        let mut split = list(
            (0..MAX_VOICE_NUMBERED_ENTRIES)
                .map(|at| item(format!("d{at}")))
                .collect(),
        );
        split.sections.push(voice::numbers::VoiceNumberedSection {
            kind: voice::numbers::SectionKind::Mode,
            entries: vec![item("m".to_string())],
        });
        assert!(validate_voice_numbered(&split).is_err());
        let mut sections = list(vec![item("d".to_string())]);
        sections.sections = vec![sections.sections[0].clone(); MAX_VOICE_NUMBERED_SECTIONS + 1];
        assert!(validate_voice_numbered(&sections).is_err());
    }

    /// The declaration's wire shape is the webview's: camelCase, and nothing
    /// it does not name.
    #[test]
    fn voice_directory_declarations_deserialize_from_the_webview_shape() {
        let parsed: voice::VoiceDirectories = serde_json::from_value(serde_json::json!({
            "deckId": "deck-1",
            "path": "/home/dev",
            "hasParent": false,
            "entries": [{ "name": "billing", "path": "/home/dev/billing" }],
        }))
        .expect("parses");
        assert_eq!(parsed.deck_id, "deck-1");
        assert!(!parsed.has_parent);
        assert_eq!(parsed.entries[0].name, "billing");
        assert!(
            serde_json::from_value::<voice::VoiceDirectories>(serde_json::json!({
                "deckId": "deck-1",
                "path": "/home/dev",
                "hasParent": false,
                "entries": [],
                "cursor": 3,
            }))
            .is_err()
        );
    }

    /// PRD #1105 M11 step 4: only a window's `Focused` event carries its focus
    /// state, in both directions; any other window event is not a focus change.
    #[test]
    fn only_a_focused_window_event_reports_focus() {
        assert_eq!(window_focus(&tauri::WindowEvent::Focused(true)), Some(true));
        assert_eq!(
            window_focus(&tauri::WindowEvent::Focused(false)),
            Some(false)
        );
        assert_eq!(window_focus(&tauri::WindowEvent::Destroyed), None);
    }

    /// PRD #802's audit blocker: a destroyed window ends capture, and an
    /// ordinary window event does not.
    ///
    /// The half of the classification a test can reach.
    /// `tauri::WindowEvent::CloseRequested` carries a `CloseRequestApi` that
    /// nothing outside tauri can construct, so it is covered by the `matches!`
    /// arm and by review rather than by an assertion here; what this pins is
    /// the direction that would be a bug in either direction — `Destroyed`
    /// must release, and a focus change must not, because focus changes arrive
    /// constantly while a user is dictating.
    /// PRD #2557 (round-3 verification, 2026-11-28): the reset the
    /// document-loss hooks call (page load started, window destroyed, web
    /// content process terminated) leaves Fleet closed, so a reload whose new
    /// document never mounts Fleet leaves no membership or tick re-reads
    /// behind; and only `Destroyed` among window events counts, so a focus
    /// change never closes it.
    #[test]
    fn a_lost_dashboard_document_closes_fleet() {
        let state = DesktopState::default();
        state.set_fleet_open(true);
        assert!(state.fleet_open());
        main_document_ended(&state);
        assert!(!state.fleet_open());
        // Idempotent: the first load, and a second hook for the same loss, are no-ops.
        main_document_ended(&state);
        assert!(!state.fleet_open());
        // A replacement document that shows Fleet says so again.
        state.set_fleet_open(true);
        assert!(state.fleet_open());
        assert!(window_ends_document(&tauri::WindowEvent::Destroyed));
        assert!(!window_ends_document(&tauri::WindowEvent::Focused(true)));
        assert!(!window_ends_document(&tauri::WindowEvent::Focused(false)));
    }

    #[test]
    fn a_destroyed_window_ends_capture_and_a_focus_change_does_not() {
        assert!(window_ends_capture(&tauri::WindowEvent::Destroyed));
        assert!(!window_ends_capture(&tauri::WindowEvent::Focused(true)));
        assert!(!window_ends_capture(&tauri::WindowEvent::Focused(false)));
    }

    /// A [`VoiceState`] whose device is a stub delivering `seconds` of tone and
    /// whose machine is a stub that grants every inhibit and counts them.
    ///
    /// The second value is the stub stream's own flag, set by its `Drop` — the
    /// only way to assert the DEVICE was released rather than merely that the
    /// state machine says idle. The third is the wake counters, which outlive
    /// every hold made from them and are therefore the only way to assert the
    /// machine was let go of rather than merely that nothing claims otherwise.
    ///
    /// **A stub inhibitor rather than the platform one**, and not only for
    /// determinism: `cargo test-fast` runs this tier dozens of tests at a time
    /// on a developer's own machine, and a test that took a real logind
    /// inhibitor would be a test suite that keeps a laptop awake.
    /// `voice::wake`'s own tests carry the one case that does touch the
    /// platform.
    fn stub_voice_state(
        seconds: f64,
    ) -> (
        VoiceState,
        Arc<std::sync::atomic::AtomicBool>,
        Arc<voice::WakeCounts>,
    ) {
        let source = voice::StubSource::tone(
            voice::AudioFormat::new(voice::TARGET_SAMPLE_RATE, 1),
            seconds,
        );
        let stopped = source.stopped();
        let inhibitor = voice::StubInhibitor::new();
        let counts = inhibitor.counts();
        (
            VoiceState {
                hold: voice::VoiceHold::with_parts(
                    Arc::new(voice::CaptureSession::new(Arc::new(source))),
                    Arc::new(voice::WakeLock::new(Arc::new(inhibitor))),
                ),
                reading: ReadingSessions::default(),
                speech: voice::speech::SpeechRevocation::default(),
                saves: tokio::sync::Mutex::new(()),
            },
            stopped,
            counts,
        )
    }

    /// PRD #1631 (review M2): the stop tells the webview the recording split
    /// once this utterance's audio is taken, and before the transcription
    /// starts, so speech the app starts while transcribing is
    /// not counted against this utterance.
    #[tokio::test]
    async fn voice_stop_reports_the_split_once_the_utterance_is_taken() {
        struct Ordered {
            inner: voice::StubTranscriber,
            order: Arc<std::sync::Mutex<Vec<&'static str>>>,
        }
        impl voice::Transcriber for Ordered {
            fn transcribe<'a>(
                &'a self,
                audio: &'a voice::Pcm16,
            ) -> voice::transcribe::TranscribeFuture<'a> {
                self.order.lock().unwrap().push("transcribe");
                self.inner.transcribe(audio)
            }
            fn backend_name(&self) -> &'static str {
                self.inner.backend_name()
            }
        }

        // Real (synthesised) speech, so the audio gate in front of the
        // transcriber lets it through and the transcriber is called.
        let speech: Vec<f32> = include_bytes!("voice/fixtures/speech/stop-john.pcm")
            .chunks_exact(2)
            .map(|pair| f32::from(i16::from_le_bytes([pair[0], pair[1]])) / 32768.0)
            .collect();
        let hold = voice::VoiceHold::with_parts(
            Arc::new(voice::CaptureSession::new(Arc::new(
                voice::StubSource::new(
                    voice::AudioFormat::new(voice::TARGET_SAMPLE_RATE, 1),
                    speech,
                ),
            ))),
            Arc::new(voice::WakeLock::new(Arc::new(voice::StubInhibitor::new()))),
        );
        hold.start().expect("the stub device opens");
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let split = {
            let order = Arc::clone(&order);
            let hold = hold.clone();
            move || {
                // `stop` moves the session to Transcribing under the lock it
                // takes the utterance's audio under.
                assert_eq!(
                    hold.status().state,
                    voice::CaptureState::Transcribing,
                    "the utterance is taken at the split"
                );
                order.lock().unwrap().push("split");
            }
        };
        let transcriber = {
            let order = Arc::clone(&order);
            move || -> Box<dyn voice::Transcriber> {
                Box::new(Ordered {
                    inner: voice::StubTranscriber::hearing("yes"),
                    order,
                })
            }
        };

        let result = stop_and_transcribe(&hold, split, transcriber)
            .await
            .expect("the stop transcribes");

        assert!(result.outcome.is_heard());
        assert_eq!(*order.lock().unwrap(), ["split", "transcribe"]);
    }

    /// A stop the device refuses — nothing is recording — reports no split.
    #[tokio::test]
    async fn a_refused_voice_stop_reports_no_split() {
        let (voice_state, _stopped, _counts) = stub_voice_state(1.0);
        let mut split = false;
        let refused = stop_and_transcribe(
            &voice_state.hold,
            || split = true,
            || -> Box<dyn voice::Transcriber> { Box::new(voice::StubTranscriber::hearing("yes")) },
        )
        .await;
        assert!(refused.is_err(), "nothing was recording: {refused:?}");
        assert!(!split);
    }

    /// PRD #802 audit blocker: the app exiting releases the microphone.
    ///
    /// Recording lifetime is Rust's, and before this the only thing that ended
    /// a recording on teardown was a React passive-effect cleanup in the
    /// webview — which a hard reload, a crashed web-content process or a
    /// destroyed window is not guaranteed to run, let alone to complete its
    /// asynchronous IPC. This asserts the device is closed and the captured
    /// audio dropped on the app's own way out, with no webview involved at all.
    #[tokio::test]
    async fn app_exit_releases_the_microphone() {
        let (voice_state, stopped, _counts) = stub_voice_state(1.0);
        let (opened, _ticket) = voice_state.hold.start().expect("the stub device opens");
        assert_eq!(opened.state, voice::CaptureState::Recording);
        assert!(
            voice_state.hold.status().captured_ms > 0,
            "the stub delivered its tone, so there is audio to drop"
        );
        assert!(!stopped.load(Ordering::Relaxed), "the device is still open");

        release_on_exit(&DesktopState::default(), &voice_state).await;

        let after = voice_state.hold.status();
        assert_eq!(
            after.state,
            voice::CaptureState::Idle,
            "app exit must leave no recording behind"
        );
        assert_eq!(
            after.captured_ms, 0,
            "app exit must drop the captured audio"
        );
        assert!(
            stopped.load(Ordering::Relaxed),
            "app exit must close the device stream"
        );
    }

    /// The compounding half of the same blocker: a capped recording.
    ///
    /// [`voice::CaptureSession::cap_reached`] releases the device but
    /// deliberately KEEPS the audio and leaves the session `Recording`, so the
    /// utterance stays the user's to send or discard. Without a Rust-side
    /// teardown, a webview that vanished at that moment left up to 960 KB of
    /// captured speech in the session with nothing able to reach it.
    #[tokio::test]
    async fn app_exit_drops_the_audio_a_capped_recording_kept() {
        let (voice_state, _stopped, _counts) = stub_voice_state(2.0);
        let (_, ticket) = voice_state.hold.start().expect("the stub device opens");
        let capped = voice_state.hold.cap_reached(ticket);
        assert!(capped.capped, "the cap released the device");
        assert_eq!(
            capped.state,
            voice::CaptureState::Recording,
            "the cap keeps the session recording on purpose"
        );
        assert!(capped.captured_ms > 0, "and keeps the audio with it");

        release_on_exit(&DesktopState::default(), &voice_state).await;

        let after = voice_state.hold.status();
        assert_eq!(after.state, voice::CaptureState::Idle);
        assert_eq!(
            after.captured_ms, 0,
            "app exit must drop the audio the cap kept"
        );
    }

    /// PRD #802's sleep work: the app exiting lets the machine sleep again.
    ///
    /// The same blocker as the microphone's, one resource over. An inhibit is
    /// invisible — there is no indicator for it the way the OS shows a live
    /// microphone — so a stuck one is a laptop that never sleeps again with
    /// nothing anywhere to explain why, and the user's remedy is a reboot.
    ///
    /// This is teardown trigger 4. The other three — `CloseRequested` and
    /// `Destroyed`, the document being replaced, and the web-content process
    /// dying on Apple's platforms — reach the same
    /// [`release_microphone`], which is what
    /// [`the_only_teardown_call_releases_both`] pins from the other side.
    #[tokio::test]
    async fn app_exit_lets_the_machine_sleep_again() {
        let (voice_state, _stopped, counts) = stub_voice_state(1.0);
        voice_state.hold.start().expect("the stub device opens");
        assert!(
            voice_state.hold.awake_held(),
            "voice on holds the machine awake"
        );
        assert_eq!(counts.outstanding(), 1);

        release_on_exit(&DesktopState::default(), &voice_state).await;

        assert!(
            !voice_state.hold.awake_held(),
            "app exit must let the machine sleep"
        );
        assert_eq!(
            counts.outstanding(),
            0,
            "and the inhibit must be given back, not merely forgotten"
        );
    }

    /// The other three teardown triggers, at the one function they share.
    ///
    /// `on_window_event`, `on_page_load` and `on_web_content_process_terminate`
    /// each call [`release_microphone`] and nothing else, and none of the three
    /// can be driven from a unit test — they need a built `tauri::App` and a
    /// real event loop. So what is pinned here is the thing they all depend on:
    /// that ONE call releases both the device and the machine.
    ///
    /// The property that no *fourth* path could release the device without the
    /// inhibit is not this test's to make, and it is not made by review either
    /// — `voice::hold`'s privacy makes `CaptureSession::cancel` unreachable
    /// from this file, so `release` is the only cancel that compiles here.
    #[test]
    fn the_only_teardown_call_releases_both() {
        let (voice_state, stopped, counts) = stub_voice_state(1.0);
        voice_state.hold.start().expect("the stub device opens");
        assert!(voice_state.hold.awake_held());

        let after = release_microphone(&voice_state);

        assert_eq!(after.state, voice::CaptureState::Idle);
        assert!(stopped.load(Ordering::Relaxed), "the device is closed");
        assert!(!voice_state.hold.awake_held(), "the machine may sleep");
        assert_eq!(counts.outstanding(), 0);
    }

    /// A machine that refuses the inhibit gets voice control anyway.
    ///
    /// The failure policy, at the level the app sees it: no error crosses the
    /// IPC boundary, no state is left half-set, and the recording is real. The
    /// only observable difference is that `awake_held` says `false` — which is
    /// the honest answer and is reported to nobody, because there is nothing a
    /// user could do about it from inside this app.
    #[test]
    fn a_refused_inhibit_does_not_take_voice_with_it() {
        // `voice_status` reads the speech settings from `desktop.toml`, so
        // point it at files this test owns rather than the developer's real
        // ones (issue #1350).
        let _settings = crate::settings::IsolatedSettingsEnv::new();
        let source =
            voice::StubSource::tone(voice::AudioFormat::new(voice::TARGET_SAMPLE_RATE, 1), 1.0);
        let voice_state = VoiceState {
            hold: voice::VoiceHold::with_parts(
                Arc::new(voice::CaptureSession::new(Arc::new(source))),
                Arc::new(voice::WakeLock::new(Arc::new(
                    voice::StubInhibitor::refusing(),
                ))),
            ),
            reading: ReadingSessions::default(),
            speech: voice::speech::SpeechRevocation::default(),
            saves: tokio::sync::Mutex::new(()),
        };

        let (opened, _ticket) = voice_state
            .hold
            .start()
            .expect("a machine that will not stay awake still has a microphone");

        assert_eq!(opened.state, voice::CaptureState::Recording);
        assert!(
            voice_status(&voice_state.hold).capture.captured_ms > 0,
            "the utterance is genuinely being captured"
        );
        assert!(!voice_state.hold.awake_held());

        release_microphone(&voice_state);
        assert_eq!(
            voice_state.hold.status().state,
            voice::CaptureState::Idle,
            "and the ordinary teardown still runs"
        );
    }

    /// A settings save that changed no deck must NOT take the switch path
    /// (PRD #741 M9).
    ///
    /// Every settings save reaches `apply_selection`, theme and zoom included,
    /// so this is not an efficiency test: the switch path detaches every
    /// terminal session, and running it unconditionally would tear down a user's
    /// live panes because they changed the colour scheme. The selection
    /// generation is the observable proxy — it is bumped on exactly the path
    /// that also detaches.
    #[tokio::test]
    async fn an_ordinary_settings_save_does_not_retarget_the_deck() {
        // `retarget_selection` writes the process-global applied selection, so
        // every test here that calls it holds this for its duration (issue
        // #1078) — otherwise a sibling's write lands between this one and the
        // `selected_endpoint()` read that decides whether the deck moved.
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let state = DesktopState::default();
        let settings = DesktopSettings::default();
        // The selection in force starts as this document's, so the save below is
        // the "changed something else" case.
        retarget_selection(&state, &settings).await;
        let before = *state.selection.borrow();

        assert!(
            !retarget_selection(&state, &settings).await,
            "saving the same document must not read as a deck change"
        );
        assert_eq!(
            *state.selection.borrow(),
            before,
            "the watcher must not be told to re-subscribe, and no session detached"
        );
    }

    /// A document selecting the whole fleet, with `hosts` as its rows — every
    /// one of them connectable, since a row with no socket path is deliberately
    /// not observed.
    fn fleet_of(hosts: &[&str]) -> DesktopSettings {
        use crate::settings::{EndpointId, EndpointSettings, RemoteEndpointSettings, Selection};
        use dot_agent_deck::remote_tunnel::{Hostname, RemoteSocketPath};

        let remote = hosts
            .iter()
            .enumerate()
            .map(|(index, host)| {
                let id = EndpointId::parse(&format!("deck00000000000{index}")).expect("a valid id");
                let mut row =
                    RemoteEndpointSettings::new(id, Hostname::parse(host).expect("a valid host"));
                row.socket = Some(RemoteSocketPath::parse("/run/deck.sock").expect("a path"));
                row
            })
            .collect();
        DesktopSettings {
            endpoints: Some(EndpointSettings {
                remote,
                selection: Selection::All,
            }),
            ..DesktopSettings::default()
        }
    }

    /// PRD #1497 audit AU-S1: a deck that leaves the fleet while reading's
    /// subscription is being confirmed is refused at the point the session
    /// would be installed, and the subscription's receiver is dropped — its
    /// source sees the session go. A fleet that did not move installs it.
    #[tokio::test]
    async fn voice_reading_is_not_installed_for_a_deck_that_left_while_subscribing() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let both = fleet_of(&["build-box.example.com", "laptop.example.com"]);
        crate::dto::apply_settings_selection(&both);
        let build_box = both
            .connectable_endpoints()
            .into_iter()
            .find(|endpoint| format!("{endpoint:?}").contains("build-box"))
            .expect("the fleet has build-box");
        let wire = crate::dto::deck_wire_id(&build_box);

        let scope = crate::dto::DeckScope::resolve(Some(&wire)).expect("an observed deck");
        let (source, events) = tokio::sync::mpsc::channel(1);
        let kept = reading_events_still_in_scope(&scope, events)
            .expect("an unmoved fleet installs the session");
        assert!(!source.is_closed());
        drop(kept);

        let scope = crate::dto::DeckScope::resolve(Some(&wire)).expect("an observed deck");
        let (source, events) = tokio::sync::mpsc::channel(1);
        // The deck leaves while the subscription is confirming.
        crate::dto::apply_settings_selection(&fleet_of(&["laptop.example.com"]));
        let refused = reading_events_still_in_scope(&scope, events)
            .expect_err("the departed deck's session is not installed");
        assert!(refused.contains("left the fleet"), "{refused}");
        assert!(source.is_closed(), "the subscription was dropped");
        crate::dto::apply_settings_selection(&DesktopSettings::default());
    }

    /// A configured deck with no socket path gets NO transport and NO watcher,
    /// however many saves go past it (PRD #742 M12).
    ///
    /// The assertion is on the two sets the live halves are driven from, and it
    /// is the half of this milestone that is easy to get wrong in the other
    /// direction: having made a socketless deck visible, the tempting next move
    /// is to make it observable too, and a watcher against an endpoint that
    /// cannot exist would retry forever against nothing. There is no endpoint to
    /// assert on, which is precisely why this is asserted by COUNT — a
    /// socketless row can contribute no key to either set, because
    /// `EndpointIdentity` is derived from a `RemoteEndpoint` and that row cannot
    /// build one.
    #[tokio::test]
    async fn a_deck_with_no_socket_gets_no_watcher_and_no_tunnel() {
        use crate::settings::{EndpointId, RemoteEndpointSettings};
        use dot_agent_deck::remote_tunnel::Hostname;

        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let state = DesktopState::default();
        let mut fleet = fleet_of(&["build-box.example.com", "laptop.example.com"]);
        let endpoints = fleet.endpoints.as_mut().expect("the fleet has a section");
        endpoints.remote.push(RemoteEndpointSettings::new(
            EndpointId::parse("halfway").expect("a valid id"),
            Hostname::parse("relay.example.com").expect("a valid host"),
        ));

        assert_eq!(
            fleet.unconfigured_decks().len(),
            1,
            "the state under test: three configured rows, one with no address"
        );
        assert_eq!(
            observed_keys(&fleet).len(),
            3,
            "the local deck and the two rows with an address — and nothing for the third"
        );

        // The watcher fan-out is `ensure_snapshot_watchers`, which iterates
        // `observed_decks()` — so what it would start is exactly what this loop
        // starts, and there is no fourth endpoint for it to reach.
        for endpoint in fleet.connectable_endpoints() {
            state.tunnels.insert_stand_in(&endpoint).await;
            assert!(
                state.start_watcher_once_for(&endpoint.identity()).is_some(),
                "every connectable deck starts unwatched: {endpoint:?}"
            );
        }
        retarget_selection(&state, &fleet).await;

        assert_eq!(
            state.tunnels.held().await,
            3,
            "a save neither builds a transport for the unaddressed deck nor drops one it never had"
        );
        assert_eq!(
            state.watched_decks(),
            observed_keys(&fleet),
            "and the watched set is the connectable set exactly — a watcher for the third \
             deck would be spinning against an address that does not exist"
        );
        assert_eq!(
            state.watched_decks().len(),
            3,
            "three watchers for four fleet members, which is the whole point of the split"
        );
    }

    /// **PRD #742 M14.** Scenario: a deck's watcher task ends — the shape a
    /// panic inside the loop takes — and the deck is then asked for a watcher
    /// again. It must get one.
    ///
    /// # Why a dead claim was worse than no claim
    ///
    /// A watcher loops forever by construction, so its task ending at all is a
    /// bug. What made that bug PERMANENT was the claim outliving it: the slot
    /// stayed in the map, every later `start_watcher_once_for` for that deck
    /// answered `None`, and the deck had no watcher for the life of the
    /// process. Every path that re-runs `ensure_snapshot_watchers` — the
    /// `desktop_bootstrap` the webview's Reconnect reaches, a settings save's
    /// `apply_selection`, and the two `desktop_run_action` arms that
    /// re-bootstrap — goes through that same refusal, so every remedy a user
    /// could reach for did nothing.
    ///
    /// # Why M14 is where it gets fixed
    ///
    /// A deck with no watcher emits no snapshot. Before M14 that deck was
    /// simply absent from the fleet view, which is wrong quietly; now it is a
    /// group saying it is being waited for, which is wrong loudly and forever.
    /// Bounding the pending state means the paths that produce a snapshot are
    /// bounded AND the thing that produces them can be restarted.
    ///
    /// The claim handed out afterwards carries a NEW token, which is what keeps
    /// the dead task's own `register_watcher` — if it is still in flight —
    /// from writing its handle into the live claim.
    #[tokio::test]
    async fn a_watcher_whose_task_has_ended_does_not_hold_the_deck_hostage() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let state = DesktopState::default();
        let fleet = fleet_of(&["build-box.example.com"]);
        let deck = fleet
            .connectable_endpoints()
            .into_iter()
            .next()
            .expect("the fleet has a deck")
            .identity();

        let first = state
            .start_watcher_once_for(&deck)
            .expect("an unwatched deck hands out a claim");
        assert!(
            state.start_watcher_once_for(&deck).is_none(),
            "a live claim refuses a second watcher, which is the whole point of the claim"
        );

        /*
            A task that RETURNS stands in for one that panicked: `is_finished`
            is true for both, and a panicking task would take the test binary's
            runtime with it in a way a test cannot read back. It is registered
            while still RUNNING, which is the ordering the real watcher has —
            registering an already-finished handle would prove nothing about the
            window this is really about.
        */
        let (release, release_rx) = tokio::sync::oneshot::channel::<()>();
        let ending = tauri::async_runtime::spawn(async move {
            let _ = release_rx.await;
        });
        state.register_watcher(&deck, first, ending);
        assert!(
            state.start_watcher_once_for(&deck).is_none(),
            "and a REGISTERED, still-running watcher refuses one too — an absent \
             handle and a finished one must not read the same"
        );

        let _ = release.send(());
        // Bounded by TIME, and by a sleep that actually parks this thread —
        // never by an iteration count on this runtime.
        //
        // `tauri::async_runtime::spawn` does not put the task on the runtime
        // `#[tokio::test]` built. With no `async_runtime::set` anywhere in this
        // binary it lands on tauri's global `default_runtime()`, a
        // multi-threaded tokio runtime with its own OS threads, so the release
        // has to travel across a runtime boundary: a worker thread there must be
        // scheduled, poll the released task to completion, and only then does
        // `is_finished` flip for the handle `watching` reads. `yield_now` here
        // reschedules only this test's own task and hands that worker nothing.
        //
        // So the old `for _ in 0..1_000 { yield_now().await }` was a ~4 ms wall
        // clock budget wearing an iteration count: measured on an idle 16-core
        // Linux box it resolved in 1–11 iterations and 17–41 us. Under 4x CPU
        // oversubscription the same loop needed 46–174 iterations and exhausted
        // all 1000 once in ten runs — reproducing, on Linux, the intermittent
        // `build-windows` failure that sent it here. Windows loses it far more
        // readily: its scheduling quantum alone is ~15.6 ms, four times the
        // budget the loop actually had.
        const RECLAIM_TIMEOUT: Duration = Duration::from_secs(5);
        const RECLAIM_POLL: Duration = Duration::from_millis(5);
        let reclaimed = tokio::time::timeout(RECLAIM_TIMEOUT, async {
            loop {
                if let Some(token) = state.start_watcher_once_for(&deck) {
                    return token;
                }
                tokio::time::sleep(RECLAIM_POLL).await;
            }
        })
        .await;

        let second =
            reclaimed.expect("a deck whose watcher task has ended must be able to get another");
        assert_ne!(
            second, first,
            "and under a NEW token, so the dead task's own register_watcher cannot \
             write its handle into the live claim"
        );

        crate::dto::apply_settings_selection(&DesktopSettings::default());
    }

    /// The live set `retain` is given names every observed deck, not the one
    /// the deck screen resolves to (PRD #742 M2).
    ///
    /// The seam this milestone is: `retain` and its map were already keyed and
    /// already took a set, and the single-deck thing was this caller building a
    /// one-element one. Asserted on keys rather than through `retarget_selection`
    /// because acquiring a remote deck's transport would spawn `ssh`; that the
    /// keys then keep their tunnels is `endpoint_tunnels`' own pair of tests.
    #[test]
    fn the_fleets_live_set_names_every_observed_deck() {
        let fleet = fleet_of(&["build-box.example.com", "laptop.example.com"]);
        let keys = observed_keys(&fleet);
        assert_eq!(keys.len(), 3, "the local deck plus both configured rows");
        assert!(keys.contains(&crate::local_deck::local_endpoint().identity()));
        for endpoint in fleet.connectable_endpoints() {
            assert!(keys.contains(&endpoint.identity()), "{endpoint:?}");
        }

        // Every other selection retains over precisely the deck it resolves to,
        // which is the set this caller built before M2 and still builds.
        let single = DesktopSettings::default();
        assert_eq!(
            observed_keys(&single),
            [single.resolve_endpoint().endpoint.identity()]
                .into_iter()
                .collect()
        );
    }

    /// Whatever the selection, the deck the screen is talking to is one the
    /// fleet observes — so `retain` can never release the transport under the
    /// deck screen's own terminals (PRD #742 M2).
    #[test]
    fn the_deck_the_screen_talks_to_is_always_one_the_fleet_observes() {
        use crate::settings::{EndpointId, EndpointSettings, Selection};

        let fleet = fleet_of(&["build-box.example.com", "laptop.example.com"]);
        let endpoints = fleet.endpoints.clone().expect("the fleet has a section");
        let selections = [
            Selection::All,
            Selection::Local,
            Selection::One(endpoints.remote[1].id.clone()),
            // The two selections that fall back: a row that is gone, and — since
            // `fleet_of` gives every row a socket — a hand-written id that never
            // named one. Both resolve to the local deck, which leads every set.
            Selection::One(EndpointId::parse("deck0000000000ff").expect("a valid id")),
        ];
        for selection in selections {
            let settings = DesktopSettings {
                endpoints: Some(EndpointSettings {
                    selection: selection.clone(),
                    ..endpoints.clone()
                }),
                ..DesktopSettings::default()
            };
            assert!(
                observed_keys(&settings).contains(&settings.resolve_endpoint().endpoint.identity()),
                "the resolved deck must be observed under {selection:?}"
            );
        }
        // And with no `[endpoints]` section at all, which resolves and observes
        // the local deck without either method reading a row.
        let bare = DesktopSettings::default();
        assert!(observed_keys(&bare).contains(&bare.resolve_endpoint().endpoint.identity()));
    }

    /// With the fleet selected, a save keeps EVERY observed deck's transport;
    /// with one deck selected, the same save keeps one (PRD #742 M2).
    ///
    /// The end-to-end version of the milestone, at the caller that was the
    /// single-deck half: `retain` and its map were already keyed by
    /// `EndpointIdentity` and already took a set, and what made the app
    /// single-deck was this function building a one-element one from
    /// `resolve()`. A remote deck's transport is seeded rather than acquired
    /// because acquiring one spawns `ssh`; `retain` never reads a connection,
    /// so the seam fabricates nothing the assertion rests on.
    #[tokio::test]
    async fn the_fleet_keeps_every_observed_decks_transport_and_one_selection_keeps_one() {
        use crate::settings::{EndpointSettings, Selection};

        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let state = DesktopState::default();
        let fleet = fleet_of(&["build-box.example.com", "laptop.example.com"]);
        let observed = fleet.connectable_endpoints();
        assert_eq!(observed.len(), 3, "the local deck plus both rows");
        for endpoint in &observed {
            state.tunnels.insert_stand_in(endpoint).await;
        }

        retarget_selection(&state, &fleet).await;
        assert_eq!(
            state.tunnels.held().await,
            3,
            "every deck the fleet observes keeps its transport across a save"
        );

        // The same document, now naming one deck. The other two leave the
        // observed set and exactly they are dropped.
        let endpoints = fleet.endpoints.clone().expect("the fleet has a section");
        let one = DesktopSettings {
            endpoints: Some(EndpointSettings {
                selection: Selection::One(endpoints.remote[0].id.clone()),
                ..endpoints
            }),
            ..DesktopSettings::default()
        };
        retarget_selection(&state, &one).await;

        assert_eq!(state.tunnels.held().await, 1);
        // Which one survived, asserted through `release` rather than `acquire`:
        // acquiring a remote deck that had wrongly been dropped would leave the
        // test spawning `ssh` at a hostname that does not resolve, so the one
        // assertion that could hang is the one not made here.
        state
            .tunnels
            .release(&one.resolve_endpoint().endpoint)
            .await;
        assert_eq!(
            state.tunnels.held().await,
            0,
            "the deck still held is the deck still selected"
        );
        crate::dto::apply_settings_selection(&DesktopSettings::default());
    }

    /// Adding a deck to the fleet is not the deck screen moving, so it must not
    /// take the switch path (PRD #742 M2).
    ///
    /// The set-level generalisation of `an_ordinary_settings_save_does_not_retarget_the_deck`,
    /// and the reason the gate stays on `resolve()`'s key rather than on the
    /// observed set: under `Selection::All` the screen and its terminals are on
    /// the local deck whatever the fleet gains or loses, so widening the gate to
    /// "the set changed" would detach a user's live panes because they added a
    /// row in the settings sheet. The tunnel the local deck already holds
    /// survives with them — `retain` over the grown set still names it.
    #[tokio::test]
    async fn growing_the_fleet_does_not_retarget_the_deck_screen() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let state = DesktopState::default();
        let one = fleet_of(&["build-box.example.com"]);
        retarget_selection(&state, &one).await;
        let before = *state.selection.borrow();
        let local = crate::local_deck::local_endpoint();
        let lease = state
            .tunnels
            .acquire(&local)
            .await
            .expect("lease the local deck");

        let grown = fleet_of(&["build-box.example.com", "laptop.example.com"]);
        assert!(
            !retarget_selection(&state, &grown).await,
            "a deck joining the fleet is not the deck screen moving"
        );

        assert_eq!(
            *state.selection.borrow(),
            before,
            "no session detached, and the watcher was not told to re-subscribe"
        );
        assert!(
            std::sync::Arc::ptr_eq(
                &lease,
                &state.tunnels.acquire(&local).await.expect("still leased")
            ),
            "the deck screen's own transport survives a fleet edit"
        );
        crate::dto::apply_settings_selection(&DesktopSettings::default());
    }

    // -----------------------------------------------------------------------
    // PRD #742 M3 — the watcher set
    //
    // M2 left exactly this half open and said so: `retain` already tears down a
    // departed deck's TRANSPORT, and a set difference is all a teardown needs —
    // but a set that GAINED a member needs a watcher STARTED, which is the one
    // set-level event a difference cannot be read backwards from, and M2 did not
    // derive it because it had no consumer. The watchers are the consumer.
    // -----------------------------------------------------------------------

    /// **Test-plan item 11.** Scenario: three decks are observed and each has
    /// claimed a watcher; the settings document is then saved with one deck
    /// removed. After the save the departed deck is no longer watched, the two
    /// that remain still are, and re-adding the departed deck hands out a fresh
    /// watcher for it.
    ///
    /// Pinned at `retarget_selection` rather than at the registry alone, because
    /// that is the function every settings save already reaches and where the
    /// transport half of the same teardown already lives — one line below
    /// `state.tunnels.retain(&observed_keys(settings))`. A watcher left running
    /// for a deck the user has dropped goes on emitting that deck's records into
    /// a view that no longer has a group for them.
    ///
    /// **What this does NOT pin**, stated because the ordering is the
    /// load-bearing half of item 11 and this cannot reach it: that the watcher
    /// ends BEFORE any further record from that deck is emitted. Emission needs
    /// an `AppHandle`, which needs a running Tauri app. #741's own answer to the
    /// same problem is the shape to copy — `watch_one_subscription` returns on
    /// the selection arm *before* its refresh, so the stale fold is discarded
    /// with the subscription that filled it rather than answering one more
    /// snapshot.
    #[tokio::test]
    async fn a_deck_that_leaves_the_fleet_stops_being_watched() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let state = DesktopState::default();
        let fleet = fleet_of(&["build-box.example.com", "laptop.example.com"]);
        for endpoint in fleet.connectable_endpoints() {
            assert!(
                state.start_watcher_once_for(&endpoint.identity()).is_some(),
                "every observed deck starts unwatched: {endpoint:?}"
            );
        }
        assert_eq!(state.watched_decks(), observed_keys(&fleet));

        let smaller = fleet_of(&["build-box.example.com"]);
        let kept = observed_keys(&smaller);
        let departed: Vec<_> = observed_keys(&fleet).difference(&kept).cloned().collect();
        assert_eq!(departed.len(), 1, "exactly one deck leaves the fleet");
        let departed = departed.into_iter().next().expect("the departed deck");

        retarget_selection(&state, &smaller).await;

        assert!(
            !state.watched_decks().contains(&departed),
            "a deck dropped from the observed set must stop being watched"
        );
        assert_eq!(
            state.watched_decks(),
            kept,
            "and the decks that stayed must keep the watchers they had"
        );
        assert!(
            state.start_watcher_once_for(&departed).is_some(),
            "a deck that rejoins the fleet needs a watcher started again, which \
             is the half a set difference cannot be read backwards from"
        );

        crate::dto::apply_settings_selection(&DesktopSettings::default());
    }

    /// **PRD #742 M3's deck stamp, at the one layer a test can reach.** Scenario:
    /// a hook event from a named deck is turned into a `desktop://daemon-event`
    /// payload. The payload must carry `deck`, and must leave `kind` and every
    /// snake_case `AgentEvent` field exactly where they were.
    ///
    /// The stamp exists because `BroadcastMsg` carries no deck id and this event
    /// was emitted unwrapped, so with N watchers "which deck is this from" had no
    /// answer at all. It is added by `#[serde(flatten)]` rather than by wrapping
    /// precisely so that `desktop/src/lib/daemonEvents.ts` needs no change —
    /// the frontend is M4's — and that is the claim this test exists to check,
    /// because a wrapper would break the evidence drawer and the handoff edges
    /// silently and nothing else here would notice.
    ///
    /// **It does not reach the emit**, which is the residual: `app.emit` needs an
    /// `AppHandle` and therefore a running Tauri app, and making the chain
    /// generic over `R: Runtime` to reach one from `MockRuntime` is a production
    /// refactor M3 deliberately did not start. So what stays unguarded is that
    /// the watcher passes its **own** endpoint here — check that by hand with two
    /// decks observed, where every payload's `deck` must equal the
    /// `connection.deckId` of the deck that emitted it.
    ///
    /// **PRD #742 M5 changed the stamp's value from the label to the key**, and
    /// the assertion below moved with it: the webview compares this against the
    /// deck id it holds the group under, and a stamp that stayed
    /// `Endpoint::describe()` would have gone on collapsing two daemons on one
    /// host into one answer after the snapshot stopped doing so.
    #[test]
    fn a_stamped_daemon_event_adds_the_deck_and_moves_nothing_else() {
        use dot_agent_deck::daemon_client::{Endpoint, LocalEndpoint};
        use dot_agent_deck::event::{AgentEvent, AgentType, BroadcastMsg, EventType};

        let event = BroadcastMsg::Event(AgentEvent {
            session_id: "pane-a-session".into(),
            agent_type: AgentType::ClaudeCode,
            event_type: EventType::ToolStart,
            tool_name: Some("Bash".into()),
            tool_detail: None,
            cwd: None,
            timestamp: chrono::Utc::now(),
            user_prompt: None,
            metadata: std::collections::HashMap::new(),
            pane_id: Some("pane-a".into()),
            agent_id: Some("agent-a".into()),
            agent_version: None,
            schema_version: None,
            live_target: None,
            background: None,
            background_revision: None,
        });
        let deck = Endpoint::Local(LocalEndpoint::at("/run/deck-a.sock"));

        let bare = serde_json::to_value(&event).expect("the unstamped payload");
        let stamped =
            serde_json::to_value(DeckStamped::new(&deck, &event)).expect("the stamped payload");

        assert_eq!(
            stamped["deck"],
            serde_json::Value::from(crate::dto::deck_wire_id(&deck)),
            "the payload must name the deck it came from, and with the same \
             token `connection.deckId` carries"
        );
        assert_ne!(
            stamped["deck"], "/run/deck-a.sock",
            "the stamp is the KEY, not the label — a deck path here is the \
             identity that cannot tell two daemons on one host apart"
        );
        assert_eq!(
            stamped["kind"], "event",
            "the internally-tagged discriminator must survive the flatten — a \
             wrapper here would strand every reader in daemonEvents.ts"
        );
        assert_eq!(stamped["tool_name"], "Bash", "snake_case fields stay put");
        assert_eq!(stamped["agent_id"], "agent-a");

        // Additive, stated as a set difference rather than field by field: the
        // frontend is M4's, so this milestone may ADD to this payload and may
        // move nothing already in it.
        let bare_keys = bare.as_object().expect("a map").clone();
        let stamped_keys = stamped.as_object().expect("a map").clone();
        for (key, value) in &bare_keys {
            assert_eq!(
                stamped_keys.get(key),
                Some(value),
                "the stamp moved `{key}`, which no frontend change accompanies"
            );
        }
        let added: Vec<_> = stamped_keys
            .keys()
            .filter(|key| !bare_keys.contains_key(*key))
            .collect();
        assert_eq!(added, vec!["deck"], "exactly one field is added");
    }

    /// Scenario: one deck's watcher is claimed twice, then the fleet is emptied
    /// and the deck is claimed again. A deck that is already watched must not
    /// hand out a second watcher, and a deck whose watcher was ended must hand
    /// out a fresh one.
    ///
    /// The N-deck form of `DesktopState::start_watcher_once`, whose `AtomicBool`
    /// is the single-deck version of exactly this: one claim per deck rather
    /// than one claim per process. Two watchers on one deck would fold the same
    /// broadcast twice and emit two snapshots per coalescing window for it.

    #[test]
    fn each_observed_deck_claims_exactly_one_watcher() {
        let state = DesktopState::default();
        let local = crate::local_deck::local_endpoint().identity();

        assert!(
            state.start_watcher_once_for(&local).is_some(),
            "the first claim starts it"
        );
        assert!(
            state.start_watcher_once_for(&local).is_none(),
            "a deck that is already watched must not start a second watcher"
        );

        state.retain_watchers(&std::collections::HashSet::new());
        assert!(
            state.watched_decks().is_empty(),
            "a deck named by no observed set keeps no watcher"
        );
        assert!(
            state.start_watcher_once_for(&local).is_some(),
            "a deck whose watcher was ended must be startable again"
        );
    }

    /// **PRD #742 M8's R2.** Scenario: watcher A claims the local deck's slot,
    /// and before it can register its handle the deck leaves the observed set
    /// and rejoins — so watcher B claims a fresh slot for the same deck. A's
    /// handle then arrives. It must be ABORTED, because A is watching under a
    /// claim nobody holds any more; and B's must be stored, because B is the
    /// watcher the registry is now tracking.
    ///
    /// Before the claim carried a token, `register_watcher` could only ask "is
    /// there a claim here". A's handle went into B's slot, B's own registration
    /// then *replaced* it, and replacing a `JoinHandle` drops it rather than
    /// aborting it — so A ran untracked and unstoppable for the life of the
    /// process, double-folding every broadcast for that deck.
    ///
    /// **What this proves:** the registry's decision, for the exact ordering the
    /// reviewer described. Abort is observed rather than assumed — each task
    /// owns a `oneshot::Sender` it never sends on, so the receiver resolves
    /// (with a closed-channel error) exactly when the task's future is dropped,
    /// which for a parked `pending()` means it was aborted. The second half is
    /// the one that fails if `register_watcher` simply aborted everything: B's
    /// handle has to still be in the slot for `retain_watchers` to end it.
    ///
    /// **What it does not prove:** that the interleaving is reachable from the
    /// real callers. The reviewer rated that low and could not construct an
    /// ordering — `spawn_deck_watcher` runs claim, spawn and register with no
    /// `.await` between the two lock acquisitions. The claim here is that the
    /// registry is correct if it ever happens, not that it does.
    #[tokio::test]
    async fn a_watcher_handle_arriving_for_someone_elses_claim_is_aborted() {
        let state = DesktopState::default();
        let deck = crate::local_deck::local_endpoint().identity();

        let a = state
            .start_watcher_once_for(&deck)
            .expect("watcher A claims the slot");
        // The deck leaves the observed set and rejoins, all before A registers.
        state.retain_watchers(&std::collections::HashSet::new());
        let b = state
            .start_watcher_once_for(&deck)
            .expect("watcher B claims the slot the deck's return re-created");
        assert_ne!(a, b, "a re-claim must not mint the token it replaced");

        // A task that never finishes on its own, and whose `Sender` is therefore
        // dropped only when the task's future is dropped — i.e. when it is
        // aborted.
        let parked = |tx: tokio::sync::oneshot::Sender<()>| {
            tauri::async_runtime::spawn(async move {
                let _tx = tx;
                std::future::pending::<()>().await;
            })
        };

        let (tx_a, rx_a) = tokio::sync::oneshot::channel::<()>();
        state.register_watcher(&deck, a, parked(tx_a));
        tokio::time::timeout(Duration::from_secs(5), rx_a)
            .await
            .expect(
                "watcher A's handle arrived for a claim that is no longer its own, so it must                  be aborted rather than stored — a dropped JoinHandle leaves the task running                  with nothing able to stop it",
            )
            .expect_err("the parked task never sends; the channel closes because it was dropped");

        // And the other half: B's handle went into B's slot, so the registry can
        // still end it. Without this, a `register_watcher` that aborted every
        // arrival would pass the assertion above.
        let (tx_b, rx_b) = tokio::sync::oneshot::channel::<()>();
        state.register_watcher(&deck, b, parked(tx_b));
        state.retain_watchers(&std::collections::HashSet::new());
        tokio::time::timeout(Duration::from_secs(5), rx_b)
            .await
            .expect("watcher B's handle must be held by the registry, so retain_watchers ends it")
            .expect_err("the parked task never sends");
    }

    /// A remote deck at `host` whose daemon listens on `socket` over there,
    /// with every optional field left off.
    fn deck_at(host: &str, socket: &str) -> dot_agent_deck::daemon_client::RemoteEndpoint {
        use dot_agent_deck::remote_tunnel::{Hostname, RemoteSocketPath};
        dot_agent_deck::daemon_client::RemoteEndpoint::new(
            Hostname::parse(host).expect("a valid hostname"),
            RemoteSocketPath::parse(socket).expect("a valid remote socket path"),
        )
    }

    /// The decision is made on the RESOLVED endpoint key, not on the stored
    /// token (PRD #741 M9).
    #[test]
    fn a_deck_moves_when_its_address_moves_even_if_the_token_does_not() {
        use dot_agent_deck::daemon_client::{Endpoint, LocalEndpoint};

        // The key both `DaemonLinks` and `EndpointTunnels` are indexed by. An
        // edit to the selected deck's address moves the tunnel, the link and
        // every terminal on it, while leaving the stored token identical — so a
        // token comparison would miss exactly the case that matters most.
        let box_22 = Endpoint::Remote(deck_at("build-box.example.com", "/run/deck.sock"));
        let box_2222 =
            Endpoint::Remote(deck_at("build-box.example.com", "/run/deck.sock").with_port(2222));
        let local = Endpoint::Local(LocalEndpoint::at("/run/deck.sock"));
        assert!(selection_moved(&box_22.identity(), &box_2222.identity()));
        assert!(!selection_moved(&local.identity(), &local.identity()));
        // A selection that falls back to local compares as local, which is what
        // the app is actually talking to.
        assert!(selection_moved(&box_22.identity(), &local.identity()));
    }

    /// The emit must not be reached with a selection change already pending
    /// (PRD #741, Greptile P1 on #1035).
    ///
    /// The composition — that this is polled immediately before
    /// `snapshot_with` — is read rather than asserted, because the emit needs
    /// an `AppHandle` and therefore a running Tauri app. What is pinned here is
    /// the decision the call site cannot show: a change from ANY point since
    /// the last observation counts, and a dead sender is not one.
    #[test]
    fn a_selection_change_is_seen_after_the_coalescing_sleep_too() {
        let (tx, rx) = tokio::sync::watch::channel(0u64);
        assert!(
            !selection_moved_since_last_seen(&rx),
            "a fresh receiver has seen the generation in force"
        );

        // What the M9 `select!` arm cannot see: the change lands while the loop
        // is in `drain_pending` or the coalescing sleep rather than parked in
        // the arm.
        tx.send(1).expect("the receiver is alive");
        assert!(
            selection_moved_since_last_seen(&rx),
            "the emit must not pair the new deck with the old fold"
        );

        // Observing it clears it, so one change ends one subscription.
        let mut rx = rx;
        rx.mark_unchanged();
        assert!(!selection_moved_since_last_seen(&rx));

        // Every sender gone is not a selection change. Taking it as one would
        // spin the refresh loop instead of coalescing it.
        drop(tx);
        assert!(
            !selection_moved_since_last_seen(&rx),
            "a dead sender must not read as a deck switch"
        );
    }

    /// The three fields `Endpoint::describe()` does not render (PRD #741,
    /// Greptile P1 on #1035).
    ///
    /// Each names a different daemon, or a different ssh route to one, while
    /// leaving `user@host[:port]` byte-identical — so while the comparison was
    /// a display string, editing any of them on the selected deck took the
    /// no-op path: nothing detached, no tunnel was released, and the held link
    /// kept talking through the route the user had just replaced.
    #[test]
    fn a_deck_moves_when_a_field_describe_does_not_render_moves() {
        use dot_agent_deck::daemon_client::Endpoint;
        use dot_agent_deck::remote_tunnel::{HostAlias, KeyPath};

        let base = deck_at("build-box.example.com", "/run/deck.sock");
        let others = [
            // A different daemon on the same host.
            deck_at("build-box.example.com", "/run/other.sock"),
            // A different key, so a different ssh identity.
            base.clone()
                .with_key(KeyPath::parse("~/.ssh/id_ed25519").expect("key path")),
            // A different route to the same host.
            base.clone()
                .with_jump(HostAlias::parse("bastion").expect("jump alias")),
        ];
        for other in others {
            assert_eq!(
                base.describe(),
                other.describe(),
                "the premise of this test is that `describe()` cannot tell these apart"
            );
            assert!(
                selection_moved(
                    &Endpoint::Remote(base.clone()).identity(),
                    &Endpoint::Remote(other.clone()).identity()
                ),
                "a field that changes the connection must move the deck: {other:?}"
            );
        }
    }

    #[derive(Clone)]
    struct PromptSubmission {
        pane_id: String,
        prompt: String,
        expected_agent_id: String,
        /// How long the delivery was given to be answered.
        timeout: Duration,
    }

    /// One `prepare-orchestration` request, recorded verbatim. PRD #819 M6's whole
    /// point is that the client ASKS, so what it asked is the assertion.
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct PrepareRequest {
        cwd: String,
        orchestration: String,
        config_revision: Option<String>,
    }

    /// A start the deck ANSWERED with a refusal: its outcome is known, so the
    /// launch may report it as definitive (PRD #1223 audit V5).
    fn refused(message: &str) -> Result<String, RoleStartFailure> {
        Err(RoleStartFailure {
            message: message.to_string(),
            indeterminate: false,
        })
    }

    /// A start whose reply never arrived: the deck may have received it, so the
    /// launch may not report "nothing started" (PRD #1223 audit V5).
    fn lost(message: &str) -> Result<String, RoleStartFailure> {
        Err(RoleStartFailure {
            message: message.to_string(),
            indeterminate: true,
        })
    }

    struct FakeOrchestrationDaemon {
        prepare_requests: Mutex<Vec<PrepareRequest>>,
        prepare_results: Mutex<VecDeque<Result<PreparedOrchestration, String>>>,
        /// Every spawn this fake was asked for, in order and by role name.
        /// `started` records the options; this records the sequence, which is
        /// what a rollback assertion needs to say WHICH role a launch died on.
        spawn_log: Mutex<Vec<String>>,
        start_tokens: Mutex<Vec<Option<String>>>,
        started: Mutex<Vec<StartAgentOptions>>,
        start_results: Mutex<VecDeque<Result<String, RoleStartFailure>>>,
        stopped: Mutex<Vec<String>>,
        reconciliation_results: Mutex<VecDeque<Result<Option<String>, String>>>,
        reconciliation_requests: Mutex<Vec<(String, String)>>,
        submissions: Mutex<Vec<PromptSubmission>>,
        /// What each context post answers, in order: `Ok` is a message the deck
        /// took, `Err` its refusal. Then `fallback_outcome` for every later one.
        outcomes: Mutex<VecDeque<Result<(), String>>>,
        fallback_outcome: Result<(), String>,
        /// PRD #1223 M6: the client library withholds the configured start —
        /// the deck does not advertise `prepared-role-command`.
        configured_unsupported: AtomicBool,
        /// The type the deck reports for a started agent (a configured role's
        /// resolved type), and the ids it was asked about.
        launched_type: Mutex<Option<AgentType>>,
        launched_type_queries: Mutex<Vec<String>>,
        /// PRD #1223 audit W6: how long the deck takes to answer a
        /// preparation. `None` is the ordinary immediate answer.
        prepare_delay: Mutex<Option<Duration>>,
        /// PRD #1223 audit F4: the starts (by position, from 0) the deck
        /// records — the spawn happened — and then never answers.
        start_hangs: Mutex<HashSet<usize>>,
        /// Every stop asked for, answered or not; `stopped` is only the ones
        /// that were confirmed.
        stop_attempts: Mutex<Vec<String>>,
        /// Issue #1958: the stops asked to keep the dispatched worktree.
        kept_stops: Mutex<Vec<String>>,
        /// Stops the deck never answers, and stops it refuses, by agent id.
        stop_hangs: Mutex<HashSet<String>>,
        stop_errors: Mutex<HashMap<String, String>>,
        /// Issue #1233 item 4: whether the deck advertises `prepare-deadline`.
        /// `false` is a deck older than #1233.
        bounds_preparation: AtomicBool,
    }

    impl FakeOrchestrationDaemon {
        fn new(
            outcomes: impl IntoIterator<Item = Result<(), String>>,
            fallback_outcome: Result<(), String>,
        ) -> Self {
            Self {
                prepare_requests: Mutex::new(Vec::new()),
                prepare_results: Mutex::new(VecDeque::new()),
                spawn_log: Mutex::new(Vec::new()),
                start_tokens: Mutex::new(Vec::new()),
                started: Mutex::new(Vec::new()),
                start_results: Mutex::new(VecDeque::new()),
                stopped: Mutex::new(Vec::new()),
                reconciliation_results: Mutex::new(VecDeque::new()),
                reconciliation_requests: Mutex::new(Vec::new()),
                submissions: Mutex::new(Vec::new()),
                outcomes: Mutex::new(outcomes.into_iter().collect()),
                fallback_outcome,
                configured_unsupported: AtomicBool::new(false),
                launched_type: Mutex::new(None),
                launched_type_queries: Mutex::new(Vec::new()),
                prepare_delay: Mutex::new(None),
                start_hangs: Mutex::new(HashSet::new()),
                stop_attempts: Mutex::new(Vec::new()),
                kept_stops: Mutex::new(Vec::new()),
                stop_hangs: Mutex::new(HashSet::new()),
                stop_errors: Mutex::new(HashMap::new()),
                bounds_preparation: AtomicBool::new(false),
            }
        }
    }

    impl FakeOrchestrationDaemon {
        /// What the deck does with one role start: records it, then answers it,
        /// refuses it, or never answers.
        async fn record_start(
            &self,
            options: StartAgentOptions,
            prep_token: Option<&str>,
        ) -> Result<String, RoleStartFailure> {
            self.spawn_log.lock().unwrap().push(format!(
                "start:{}",
                options.display_name.as_deref().unwrap_or("?")
            ));
            self.start_tokens
                .lock()
                .unwrap()
                .push(prep_token.map(str::to_string));
            let (index, agent_id) = {
                let mut started = self.started.lock().unwrap();
                let index = started.len();
                started.push(options);
                (index, format!("agent-{index}"))
            };
            let hangs = self.start_hangs.lock().unwrap().contains(&index);
            if hangs {
                std::future::pending::<()>().await;
            }
            self.start_results
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Ok(agent_id))
        }
    }

    impl OrchestrationDaemon for FakeOrchestrationDaemon {
        async fn prepare_orchestration(
            &self,
            cwd: &str,
            orchestration: &str,
            config_revision: Option<&str>,
        ) -> Result<PreparedOrchestration, String> {
            self.prepare_requests.lock().unwrap().push(PrepareRequest {
                cwd: cwd.to_string(),
                orchestration: orchestration.to_string(),
                config_revision: config_revision.map(str::to_string),
            });
            // Read and released before the await: the guard is not `Send`, and
            // holding it across one would make this future unspawnable.
            let delay = *self.prepare_delay.lock().unwrap();
            if let Some(delay) = delay {
                tokio::time::sleep(delay).await;
            }
            self.prepare_results
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Ok(prepared_orchestration()))
        }

        fn bounds_preparation(&self) -> bool {
            self.bounds_preparation.load(Ordering::SeqCst)
        }

        async fn start_configured_role(
            &self,
            options: StartAgentOptions,
            prep_token: &str,
            _runs_in: dot_agent_deck::daemon_protocol::RunsIn,
        ) -> Result<GatedQuery<String>, RoleStartFailure> {
            if self.configured_unsupported.load(Ordering::SeqCst) {
                return Ok(GatedQuery::Unsupported);
            }
            self.record_start(options, Some(prep_token))
                .await
                .map(GatedQuery::Answered)
        }

        async fn launched_agent_type(&self, agent_id: &str) -> Result<Option<AgentType>, String> {
            self.launched_type_queries
                .lock()
                .unwrap()
                .push(agent_id.to_string());
            Ok(self.launched_type.lock().unwrap().clone())
        }

        async fn stop_orchestration_agent(
            &self,
            agent_id: &str,
            how: StopHow,
        ) -> Result<(), String> {
            self.stop_attempts
                .lock()
                .unwrap()
                .push(agent_id.to_string());
            if how.keep_worktree {
                self.kept_stops.lock().unwrap().push(agent_id.to_string());
            }
            let hangs = self.stop_hangs.lock().unwrap().contains(agent_id);
            if hangs {
                std::future::pending::<()>().await;
            }
            let refusal = self.stop_errors.lock().unwrap().get(agent_id).cloned();
            if let Some(refusal) = refusal {
                return Err(refusal);
            }
            self.stopped.lock().unwrap().push(agent_id.to_string());
            Ok(())
        }

        async fn reconcile_orchestration_agent(
            &self,
            pane_id: &str,
            orchestration_id: &str,
            _timeout: Duration,
        ) -> Result<Option<String>, String> {
            self.reconciliation_requests
                .lock()
                .unwrap()
                .push((pane_id.to_string(), orchestration_id.to_string()));
            self.reconciliation_results
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Ok(None))
        }

        async fn post_coordinator_prompt(
            &self,
            pane_id: &str,
            prompt: &str,
            expected_agent_id: &str,
            timeout: Duration,
        ) -> Result<String, String> {
            self.submissions.lock().unwrap().push(PromptSubmission {
                pane_id: pane_id.to_string(),
                prompt: prompt.to_string(),
                expected_agent_id: expected_agent_id.to_string(),
                timeout,
            });
            let outcome = self
                .outcomes
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| self.fallback_outcome.clone());
            outcome.map(|()| "m-k3xzq2ab-00000000000000aa".to_string())
        }
    }

    fn config_role(name: &str, start: bool) -> ProjectRole {
        ProjectRole {
            name: name.into(),
            start,
            runs_in: Default::default(),
        }
    }

    /// The daemon's default answer to `prepare-orchestration`: a canonical path that
    /// deliberately DIFFERS from every spelling the tests send, so a spawn that
    /// reuses the caller's string instead of the daemon's is a failed assertion
    /// rather than a coincidence.
    fn prepared_orchestration() -> PreparedOrchestration {
        PreparedOrchestration {
            context_path: "/canonical/project/.dot-agent-deck/orchestrator-context-0123456789abcdef0123456789abcdef.md"
                .into(),
            path: "/canonical/project".into(),
            token: "prep-token-1".into(),
            roles: vec![config_role("planner", true), config_role("builder", false)],
            prompt: "Read .dot-agent-deck/orchestrator-context-0123456789abcdef0123456789abcdef.md and \
                     carry out your task."
                .into(),
            on_demand: false,
        }
    }

    /// PRD #819 M6 rewrote this test rather than deleting it, because the
    /// migration destroys its premise rather than its subject.
    ///
    /// What it used to do: write a real `.dot-agent-deck.toml` into a temp
    /// directory, call the old `prepare_orchestration_launch`, and read the
    /// coordinator context back **off this machine's disk**. Every one of those
    /// steps is now a defect — the client neither reads a project config nor
    /// writes a context, and against a remote daemon doing either was silently
    /// wrong. The content half of that assertion was re-established daemon-side
    /// by the lane-1 `project/launch/001`, so it is not lost; what belongs here
    /// is the half only this seam can state.
    ///
    /// So it now pins that the client **asks**. The fixture keeps the real
    /// config file, and keeps it saying something DIFFERENT from what the fake
    /// daemon answers, precisely so a reintroduced local read fails the test
    /// instead of passing it by agreeing with itself.
    #[tokio::test]
    async fn orchestration_launch_asks_the_daemon_and_reads_no_project_from_disk() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let project_dir = std::env::temp_dir().join(format!(
            "dot-agent-deck-desktop-orchestration-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir(&project_dir).unwrap();
        // A config that DISAGREES with the daemon: reversed role order, and a
        // start marker on the other role. A client that reads it would answer
        // `builder` first, marked as the start role.
        std::fs::write(
            project_dir.join(".dot-agent-deck.toml"),
            r#"
[[orchestrations]]
name = "loop"

[[orchestrations.roles]]
name = "builder"
command = "configured-builder"
start = true

[[orchestrations.roles]]
name = "planner"
command = "configured-planner"
"#,
        )
        .unwrap();

        let cwd = project_dir.to_str().unwrap().to_string();
        let daemon = FakeOrchestrationDaemon::new(std::iter::empty(), Ok(()));

        let prepared = prepare_orchestration_launch(&daemon, "loop", &cwd, Some("revision-7"))
            .await
            .unwrap();

        // The request went out verbatim, including the revision the picker
        // resolved against, which is what closes the window between the pick
        // and the write.
        assert_eq!(
            *daemon.prepare_requests.lock().unwrap(),
            [PrepareRequest {
                cwd: cwd.clone(),
                orchestration: "loop".into(),
                config_revision: Some("revision-7".into()),
            }]
        );

        // The DAEMON's roles and order won, not the file's.
        assert_eq!(prepared.roles, prepared_orchestration().roles);
        // The coordinator prompt is the daemon's, not a sentence composed here.
        assert_eq!(prepared.prompt, prepared_orchestration().prompt);
        assert_eq!(prepared.token, "prep-token-1");

        // And nothing was written to this machine. The old test read this exact
        // file back and asserted on its contents; now its absence is the point.
        assert!(
            !project_dir.join(".dot-agent-deck").exists(),
            "the client must publish no coordinator context of its own"
        );

        std::fs::remove_dir_all(project_dir).unwrap();
    }

    /// The invariant, at the seam where PRD #220's bug would recur: the
    /// canonical spelling the daemon prepared against is the one every spawn
    /// uses, not the spelling the caller sent.
    #[tokio::test]
    async fn the_prepared_canonical_path_is_the_spawn_cwd() {
        let daemon = FakeOrchestrationDaemon::new([Ok(())], Ok(()));
        let prepared = prepare_orchestration_launch(
            &daemon,
            "loop",
            // A symlinked alias, whose basename differs from the canonical
            // directory's — which is exactly what makes an empty orchestration
            // name resolve differently on the two spellings.
            "/home/dev/current",
            None,
        )
        .await
        .unwrap();

        launch_configured_orchestration(
            &daemon,
            "loop",
            None,
            &prepared,
            32,
            120,
            "orchestration-1",
        )
        .await
        .unwrap();

        let started = daemon.started.lock().unwrap();
        assert_eq!(started.len(), 2);
        for options in started.iter() {
            assert_eq!(options.cwd.as_deref(), Some("/canonical/project"));
            assert!(
                matches!(
                    options.tab_membership.as_ref(),
                    Some(TabMembership::Orchestration {
                        orchestration_cwd: Some(cwd),
                        ..
                    }) if cwd == "/canonical/project"
                ),
                "the orchestration cwd must be the canonical one too"
            );
        }
        drop(started);

        // Every role presents the preparation's token, so a spawn against a
        // preparation that has since aged out is refused daemon-side.
        assert_eq!(
            *daemon.start_tokens.lock().unwrap(),
            [
                Some("prep-token-1".to_string()),
                Some("prep-token-1".to_string())
            ]
        );
    }

    /// Issue #1044. Scenario: launch from the Runs form once with a run name
    /// and once with the Name cleared. Every role carries the name as its
    /// orchestration membership's title in the first launch; in the second
    /// none carries a title at all, so the tab falls back to the
    /// orchestration's name — the TUI's rule, rather than the orchestration
    /// name repeated as a title, which is what this launch used to send.
    #[tokio::test]
    async fn the_run_name_is_every_roles_title_and_an_empty_one_sends_none() {
        for (title, expected) in [
            (
                Some("project-orchestrator-2"),
                Some("project-orchestrator-2"),
            ),
            (None, None),
        ] {
            let daemon = FakeOrchestrationDaemon::new([Ok(())], Ok(()));
            launch_configured_orchestration(
                &daemon,
                "loop",
                title,
                &prepared_launch("/canonical/project", "Read the context."),
                32,
                120,
                "orchestration-1044",
            )
            .await
            .unwrap();

            let started = daemon.started.lock().unwrap();
            assert_eq!(started.len(), 2);
            for options in started.iter() {
                match options.tab_membership.as_ref() {
                    Some(TabMembership::Orchestration {
                        name,
                        display_title,
                        ..
                    }) => {
                        assert_eq!(name, "loop", "the orchestration identity is unchanged");
                        assert_eq!(display_title.as_deref(), expected);
                    }
                    other => panic!("an orchestration role's membership, got {other:?}"),
                }
            }
        }
    }

    /// PRD #819 audit follow-up. Scenario: prepare an orchestration, then launch it
    /// against a daemon that does not know the prepared-start verb — it answers
    /// the structured `malformed request: unknown variant
    /// \`start-prepared-agent\`` such a daemon replies with, on the spawn's own
    /// connection. The launch must fail closed: **nothing started at all**,
    /// nothing to roll back, and no coordinator briefed.
    ///
    /// This replaces the peer re-verification the preceding round added. That
    /// checked the daemon on a SEPARATE connection immediately before each
    /// prepared spawn, which narrowed the substitution window to the gap between
    /// two `connect()` calls but could not shut it. The verb shuts it: there is
    /// no window, because the refusal arrives on the connection the spawn would
    /// have used.
    ///
    /// The refusal lands on the FIRST role deliberately, which is what makes
    /// this a different assertion from
    /// `lost_start_response_reconciles_failed_pane_before_rollback` — that one
    /// dies on role two and pins the ROLLBACK; this one pins that a refused
    /// launch can leave nothing behind to roll back.
    ///
    /// **Honest about what it discriminates:** the desktop reaches the daemon
    /// through `OrchestrationDaemon`, which hides the op, so this test would also
    /// pass before the verb existed with a different scripted string. It is here
    /// to name the scenario at the layer a user meets it. The evidence that the
    /// op actually changed is `the_client_routes_a_presented_token_onto_the_prepared_verb`
    /// and `a_prepared_start_is_a_distinct_op_an_older_daemon_refuses_closed`
    /// in the root crate, each verified by removing its fix.
    #[tokio::test]
    async fn a_daemon_without_the_prepared_verb_fails_the_launch_closed() {
        let daemon = FakeOrchestrationDaemon::new([Ok(())], Ok(()));
        daemon.start_results.lock().unwrap().push_back(refused(
            "malformed request: unknown variant `start-prepared-agent`, expected one of \
             `list-agents`, `start-agent`, `hello`",
        ));
        let prepared = prepare_orchestration_launch(&daemon, "loop", "/home/dev/project", None)
            .await
            .unwrap();

        let failure = launch_configured_orchestration(
            &daemon,
            "loop",
            None,
            &prepared,
            32,
            120,
            "orchestration-1",
        )
        .await
        .unwrap_err();
        let error = &failure.message;

        assert!(
            error.contains("start-prepared-agent"),
            "the daemon's own refusal must survive to the user: {error}"
        );
        // Exactly one spawn was ATTEMPTED and it was refused — which is what
        // makes this the daemon's answer rather than this client declining to
        // ask — and the second role was never reached. (`started` records
        // attempts, not successes: the fake logs the options before consulting
        // its scripted result, which is what
        // `lost_start_response_reconciles_failed_pane_before_rollback` relies on
        // to find the failed role's pane.)
        assert_eq!(*daemon.spawn_log.lock().unwrap(), ["start:planner"]);
        assert_eq!(daemon.started.lock().unwrap().len(), 1);
        assert!(
            daemon.stopped.lock().unwrap().is_empty(),
            "the one attempt was refused, so no role is live and there is nothing to roll back"
        );
        assert!(
            daemon.submissions.lock().unwrap().is_empty(),
            "a launch that failed closed must not brief a coordinator"
        );
    }

    /// PRD #819 audit fix. Scenario: connect to a daemon that speaks this exact
    /// protocol version, offers the read-only project verbs and withholds
    /// `prepare-orchestration` (and its legacy `prepare-workflow`). The launch must stop with the daemon's own
    /// `unsupported-platform` code and a sentence a user can act on, instead of
    /// the uniform capability-withhold sentence that says nothing about why.
    ///
    /// The three negative cases are asserted in the same test because each is a
    /// clause of the inference: an unadvertised daemon, a daemon that DOES
    /// advertise the verb, and a set that is not a platform-narrowed one all
    /// keep the generic path.
    #[test]
    fn a_withheld_prepare_orchestration_reads_as_an_unsupported_platform() {
        use dot_agent_deck::daemon_client::DaemonCapabilities;
        use dot_agent_deck::daemon_protocol::{
            AttachResponse, CAP_LIST_PROJECTS, CAP_PREPARE_ORCHESTRATION, CAP_PREPARE_WORKFLOW,
            CAP_RESOLVE_PROJECT, PROJECT_ERR_UNSUPPORTED_PLATFORM,
        };

        fn advertising(capabilities: &[&str]) -> DaemonCapabilities {
            DaemonCapabilities::from_hello(&AttachResponse {
                capabilities: Some(capabilities.iter().map(|c| (*c).to_string()).collect()),
                ..AttachResponse::ok()
            })
        }

        // The platform-narrowed set: exactly what a non-Unix daemon advertises.
        let error = ensure_daemon_can_prepare(Some(&advertising(&[
            CAP_LIST_PROJECTS,
            CAP_RESOLVE_PROJECT,
        ])))
        .unwrap_err();
        assert!(
            error.starts_with(&format!("{PROJECT_ERR_UNSUPPORTED_PLATFORM}: ")),
            "the code must be the first token so the webview can match it: {error}"
        );
        assert!(
            error.contains("owner-only") && error.contains("Nothing was started"),
            "the sentence must say what happened and why: {error}"
        );
        assert!(
            !error.contains(CAP_PREPARE_WORKFLOW),
            "the sentence must not print the legacy capability string: {error}"
        );

        // Not classified: nothing captured, nothing advertised, the verb present,
        // and a set that says nothing about a platform.
        assert!(ensure_daemon_can_prepare(None).is_ok());
        assert!(ensure_daemon_can_prepare(Some(&DaemonCapabilities::absent())).is_ok());
        // Issue #1045: either spelling of the verb counts as advertising it —
        // the current one, or only the legacy one a pre-#1045 daemon sends.
        assert!(
            ensure_daemon_can_prepare(Some(&advertising(&[
                CAP_LIST_PROJECTS,
                CAP_RESOLVE_PROJECT,
                CAP_PREPARE_ORCHESTRATION,
            ])))
            .is_ok()
        );
        assert!(
            ensure_daemon_can_prepare(Some(&advertising(&[
                CAP_LIST_PROJECTS,
                CAP_RESOLVE_PROJECT,
                CAP_PREPARE_WORKFLOW,
            ])))
            .is_ok()
        );
        assert!(ensure_daemon_can_prepare(Some(&advertising(&["something-else"]))).is_ok());
    }

    /// PRD #1223 audit V1, guarded (audit W6): against a deck older than issue
    /// #1233 the preparation is under NO client-side deadline, and nothing else
    /// in the suite would notice if one were put back.
    ///
    /// Every other deck call a launch makes is bounded at
    /// [`ORCHESTRATION_ROLE_START_TIMEOUT`], and the reason this one is not is
    /// integrity rather than patience: such a deck resolves, composes, issues
    /// the token and publishes the coordinator context on its blocking pool,
    /// and dropping the client's future stops none of that — so a preparation
    /// reported here as timed out could still publish afterwards, over a
    /// retry's context once the retry's last prepared-role check had passed.
    ///
    /// The clock is paused, so a deck that takes four times the role-start
    /// bound to answer costs the test nothing and would trip any `timeout`
    /// wrapped around this call.
    #[tokio::test(start_paused = true)]
    async fn a_slow_preparation_on_an_older_deck_is_waited_out_rather_than_timed_out() {
        let daemon = FakeOrchestrationDaemon::new(std::iter::empty(), Ok(()));
        *daemon.prepare_delay.lock().unwrap() = Some(ORCHESTRATION_ROLE_START_TIMEOUT * 4);

        let prepared = prepare_orchestration_launch(&daemon, "loop", "/home/dev/repo", None)
            .await
            .expect("a preparation the deck answers late must still be accepted");

        assert!(!prepared.path.is_empty());
        assert!(!prepared.roles.is_empty());
        assert_eq!(daemon.prepare_requests.lock().unwrap().len(), 1);
    }

    /// Issue #1233 item 4: against a deck that advertises `prepare-deadline`
    /// the preparation IS bounded, at the same per-call bound as every other
    /// deck call, and the error names the preparation.
    ///
    /// Safe there and only there: that deck answers within its own shorter
    /// deadline, and withdraws a preparation it could not finish rather than
    /// publishing it after the client gave up. The clock is paused, so the
    /// bound elapses without the test waiting on it.
    #[tokio::test(start_paused = true)]
    async fn a_slow_preparation_on_a_deadline_deck_is_bounded() {
        let daemon = FakeOrchestrationDaemon::new(std::iter::empty(), Ok(()));
        daemon.bounds_preparation.store(true, Ordering::SeqCst);
        *daemon.prepare_delay.lock().unwrap() = Some(crate::daemon_bridge::DECK_REPLY_TIMEOUT * 4);

        let error = prepare_orchestration_launch(&daemon, "loop", "/home/dev/repo", None)
            .await
            .expect_err("a deadline deck that never answers must be given up on");

        assert!(
            error.contains("PrepareOrchestration")
                && error.contains(&format!(
                    "{}s",
                    crate::daemon_bridge::DECK_REPLY_TIMEOUT.as_secs()
                )),
            "the error names the call and its bound: {error}"
        );
        assert_eq!(daemon.prepare_requests.lock().unwrap().len(), 1);

        // And one that answers inside the bound is accepted as usual.
        *daemon.prepare_delay.lock().unwrap() = Some(crate::daemon_bridge::DECK_REPLY_TIMEOUT / 2);
        prepare_orchestration_launch(&daemon, "loop", "/home/dev/repo", None)
            .await
            .expect("a deadline deck that answers in time is accepted");
    }

    /// A refused preparation starts nothing — not even a subscription. The
    /// "project left the known set between listing and launch" case arrives
    /// here as exactly this, and the webview presents it like the empty state
    /// rather than as an error.
    #[tokio::test]
    async fn a_refused_preparation_starts_no_roles() {
        let daemon = FakeOrchestrationDaemon::new(std::iter::empty(), Ok(()));
        daemon.prepare_results.lock().unwrap().push_back(Err(
            "unresolved: that path is not a project this daemon can offer".into(),
        ));

        let error = prepare_orchestration_launch(&daemon, "loop", "/home/dev/gone", None)
            .await
            .unwrap_err();

        assert!(error.contains("unresolved"), "unexpected error: {error}");
        assert!(daemon.started.lock().unwrap().is_empty());
    }

    /// A daemon that prepared but reported no canonical path, or no coordinator
    /// prompt, is refused rather than papered over. Both fields are
    /// `#[serde(default)]`, so an older daemon decodes them as empty strings —
    /// and neither is something this client may invent: the path would
    /// reintroduce the spelling bug, and the prompt names a project-state file
    /// only the daemon wrote.
    #[tokio::test]
    async fn an_unreported_path_or_prompt_refuses_the_launch() {
        for (mutate, expected) in [
            (
                Box::new(|prepared: &mut PreparedOrchestration| prepared.path.clear())
                    as Box<dyn Fn(&mut PreparedOrchestration)>,
                "canonical project path",
            ),
            (
                Box::new(|prepared: &mut PreparedOrchestration| prepared.prompt = "   ".into()),
                "orchestrator prompt",
            ),
        ] {
            let daemon = FakeOrchestrationDaemon::new(std::iter::empty(), Ok(()));
            let mut prepared = prepared_orchestration();
            mutate(&mut prepared);
            daemon
                .prepare_results
                .lock()
                .unwrap()
                .push_back(Ok(prepared));

            let error = prepare_orchestration_launch(&daemon, "loop", "/home/dev/project", None)
                .await
                .unwrap_err();

            assert!(error.contains(expected), "unexpected error: {error}");
            assert!(daemon.started.lock().unwrap().is_empty());
        }
    }

    /// A publish refusal reaches the caller **whole** — the path, the mode and
    /// the `chmod` command the daemon composed (issue #1047 §2).
    ///
    /// This is the client half of that fix and the reason it needs a guard of
    /// its own. The daemon has always logged a message naming the mode and the
    /// remedy; what the desktop showed was the shorter sentence that crossed the
    /// wire, so a user saw "remove those write bits and retry" with no path and
    /// no command. The daemon now sends the long one, and nothing between the
    /// socket and the toast may shorten it again — `safe_message` bounds the
    /// string at 2048 characters, which this sits far inside, and a future
    /// tightening of that bound would fail here rather than silently re-open the
    /// defect that cost three launches and a filesystem-wide `find`.
    #[tokio::test]
    async fn a_publish_refusal_reaches_the_caller_with_its_path_and_remedy_intact() {
        let sentence = "publish-failed: /home/dev/project/.dot-agent-deck is mode 0775, which \
                        grants write to group or other — another local account could replace the \
                        orchestrator context's directory entry after it is published. The \
                        daemon tried to clear those bits and could not, so publishing is refused. \
                        On the machine running the daemon, run: chmod go-w \
                        '/home/dev/project/.dot-agent-deck'";
        let daemon = FakeOrchestrationDaemon::new(std::iter::empty(), Ok(()));
        daemon
            .prepare_results
            .lock()
            .unwrap()
            .push_back(Err(sentence.to_string()));

        let error = prepare_orchestration_launch(&daemon, "loop", "/home/dev/project", None)
            .await
            .unwrap_err();

        assert_eq!(error, sentence, "the sentence must arrive verbatim");
        assert!(error.contains("/home/dev/project/.dot-agent-deck"));
        assert!(error.contains("chmod go-w"));
        assert!(error.contains("0775"));
        assert!(daemon.started.lock().unwrap().is_empty());
    }

    /// PRD #1666 S5: a non-Pi coordinator's context is posted to its start
    /// role's inbox once, bound to the start role's agent, with no readiness
    /// wait, no seed buffer and no retry.
    #[tokio::test]
    async fn non_pi_launch_posts_its_context_once_to_the_start_role() {
        let daemon = FakeOrchestrationDaemon::new([Ok(())], Err("no live target".to_string()));
        let seed = "Read .dot-agent-deck/orchestrator-context-0123456789abcdef0123456789abcdef.md and wait.";

        let launched = launch_configured_orchestration(
            &daemon,
            "loop",
            None,
            &prepared_launch("/tmp/project", seed),
            32,
            120,
            "orchestration-1",
        )
        .await
        .unwrap();

        assert_eq!(launched.start_agent_id, "agent-0");
        assert_eq!(
            launched.agent_ids,
            ["agent-0".to_string(), "agent-1".to_string()]
        );
        let started = daemon.started.lock().unwrap();
        assert_eq!(started.len(), 2);
        assert_eq!(started[0].seed, None, "the context is posted, not seeded");
        assert_eq!(started[1].seed, None);
        drop(started);

        let submissions = daemon.submissions.lock().unwrap();
        assert_eq!(submissions.len(), 1);
        assert_eq!(submissions[0].prompt, seed);
        assert_eq!(submissions[0].expected_agent_id, "agent-0");
        let start_pane = daemon.started.lock().unwrap()[0]
            .env
            .iter()
            .find(|(key, _)| key == DOT_AGENT_DECK_PANE_ID)
            .map(|(_, value)| value.clone())
            .expect("the start role carries a pane id");
        assert_eq!(submissions[0].pane_id, start_pane);
        assert_eq!(submissions[0].timeout, COORDINATOR_DELIVERY_RPC_TIMEOUT);
        drop(submissions);

        assert!(daemon.stopped.lock().unwrap().is_empty());
    }

    /// Scenario: the New agent dialog launches a prepared orchestration whose
    /// start role is not Pi (PRD #1223 M6). Every role is started in the
    /// preparation's order through the configured-command start — no command,
    /// agent type or seed of the client's own — with the prepared token, one
    /// shared orchestration id, the run's title and a minted pane id each; then
    /// the coordinator prompt the DECK composed is delivered to the start
    /// role's pane through the acknowledged Runs delivery.
    #[tokio::test]
    async fn a_configured_launch_starts_every_role_and_delivers_to_a_non_pi_coordinator() {
        let daemon = FakeOrchestrationDaemon::new([Ok(())], Ok(()));
        *daemon.launched_type.lock().unwrap() = Some(AgentType::ClaudeCode);
        let prepared = prepared_orchestration();

        let launched = launch_configured_orchestration(
            &daemon,
            "loop",
            Some("demo-orchestrator-1"),
            &prepared,
            32,
            120,
            "orchestration-m6",
        )
        .await
        .unwrap();

        assert_eq!(launched.start_agent_id, "agent-0");
        assert_eq!(launched.agent_ids, ["agent-0", "agent-1"]);
        assert_eq!(
            *daemon.spawn_log.lock().unwrap(),
            ["start:planner", "start:builder"],
            "the preparation's role order"
        );
        assert!(
            daemon
                .start_tokens
                .lock()
                .unwrap()
                .iter()
                .all(|token| token.as_deref() == Some("prep-token-1"))
        );
        let started = daemon.started.lock().unwrap();
        let mut pane_ids = HashSet::new();
        for (index, (options, role)) in started.iter().zip(&prepared.roles).enumerate() {
            assert_eq!(
                options.command, None,
                "the deck runs the configured command"
            );
            assert_eq!(options.agent_type, None);
            assert_eq!(options.seed, None);
            assert_eq!(options.cwd.as_deref(), Some("/canonical/project"));
            assert_eq!(options.display_name.as_deref(), Some(role.name.as_str()));
            let pane_id = options
                .env
                .iter()
                .find(|(key, _)| key == DOT_AGENT_DECK_PANE_ID)
                .map(|(_, value)| value.clone())
                .expect("every role carries a minted pane id");
            assert!(pane_ids.insert(pane_id), "one pane id per role");
            match options.tab_membership.as_ref() {
                Some(TabMembership::Orchestration {
                    name,
                    role_index,
                    role_name,
                    is_start_role,
                    orchestration_cwd,
                    display_title,
                    orchestration_id,
                }) => {
                    assert_eq!(name, "loop");
                    assert_eq!(*role_index, index);
                    assert_eq!(role_name, &role.name);
                    assert_eq!(*is_start_role, role.start);
                    assert_eq!(orchestration_cwd.as_deref(), Some("/canonical/project"));
                    assert_eq!(display_title.as_deref(), Some("demo-orchestrator-1"));
                    assert_eq!(orchestration_id.as_deref(), Some("orchestration-m6"));
                }
                other => panic!("an orchestration role's membership, got {other:?}"),
            }
        }
        drop(started);

        assert_eq!(*daemon.launched_type_queries.lock().unwrap(), ["agent-0"]);
        let submissions = daemon.submissions.lock().unwrap();
        assert_eq!(submissions.len(), 1);
        assert_eq!(submissions[0].prompt, prepared.prompt);
        assert_eq!(submissions[0].expected_agent_id, "agent-0");
        drop(submissions);
        assert!(daemon.stopped.lock().unwrap().is_empty());
    }

    /// Scenario: the same launch, but the deck reports the start role it just
    /// started as Pi — so the deck seeded it natively, as the TUI's Pi
    /// coordinators are (PRD #201). The client delivers nothing itself, which
    /// would type the prompt in a second time, and the launch succeeds.
    #[tokio::test]
    async fn a_configured_launch_leaves_a_pi_coordinators_prompt_to_the_deck() {
        let daemon = FakeOrchestrationDaemon::new([], Ok(()));
        *daemon.launched_type.lock().unwrap() = Some(AgentType::Pi);

        let launched = launch_configured_orchestration(
            &daemon,
            "loop",
            None,
            &prepared_orchestration(),
            32,
            120,
            "orchestration-pi",
        )
        .await
        .expect("a Pi coordinator launches from this flow");

        assert_eq!(launched.start_agent_id, "agent-0");
        assert!(
            daemon.submissions.lock().unwrap().is_empty(),
            "the deck seeded the Pi coordinator; the client must not deliver a second copy"
        );
        assert!(daemon.stopped.lock().unwrap().is_empty());
        let started = daemon.started.lock().unwrap();
        assert!(
            started.iter().all(|options| matches!(
                options.tab_membership.as_ref(),
                Some(TabMembership::Orchestration {
                    display_title: None,
                    ..
                })
            )),
            "an empty Name sends no title, so the tab falls back to the orchestration's name"
        );
    }

    /// Scenario: the second role is refused mid-launch. The role already
    /// started is stopped again, no coordinator prompt is delivered, and the
    /// error names both the role that failed and the roles that had started —
    /// which the dialog shows inline.
    #[tokio::test]
    async fn a_configured_launch_stops_the_started_roles_when_a_later_role_is_refused() {
        let daemon = FakeOrchestrationDaemon::new([], Ok(()));
        daemon
            .start_results
            .lock()
            .unwrap()
            .extend([Ok("agent-0".to_string()), refused("builder refused")]);

        let failure = launch_configured_orchestration(
            &daemon,
            "loop",
            Some("run"),
            &prepared_orchestration(),
            32,
            120,
            "orchestration-partial",
        )
        .await
        .expect_err("a refused role fails the launch");
        let error = &failure.message;

        assert!(
            error.contains("failed to start orchestration role builder: builder refused"),
            "{error}"
        );
        assert!(error.contains("roles already started: planner"), "{error}");
        assert!(
            error.contains("stopped 1 already-started role(s)"),
            "{error}"
        );
        assert_eq!(*daemon.stopped.lock().unwrap(), ["agent-0"]);
        assert!(daemon.submissions.lock().unwrap().is_empty());
        assert!(daemon.launched_type_queries.lock().unwrap().is_empty());
        assert!(
            failure.unconfirmed_stops.is_empty(),
            "a confirmed rollback carries no cleanup warning"
        );
    }

    /// Scenario: the deck does not advertise `prepared-role-command`, so the
    /// client library withholds the very first role start. Nothing was
    /// started, nothing is stopped, and the refusal says why.
    #[tokio::test]
    async fn a_configured_launch_on_a_deck_without_the_capability_starts_nothing() {
        let daemon = FakeOrchestrationDaemon::new([], Ok(()));
        daemon.configured_unsupported.store(true, Ordering::SeqCst);

        let failure = launch_configured_orchestration(
            &daemon,
            "loop",
            Some("run"),
            &prepared_orchestration(),
            32,
            120,
            "orchestration-older",
        )
        .await
        .expect_err("an older deck cannot launch");
        let error = &failure.message;

        assert!(
            error.contains(CONFIGURED_ROLE_COMMAND_UNSUPPORTED),
            "{error}"
        );
        assert!(error.contains("no role had started"), "{error}");
        assert!(daemon.started.lock().unwrap().is_empty());
        assert!(daemon.stopped.lock().unwrap().is_empty());
        assert!(daemon.submissions.lock().unwrap().is_empty());
    }

    /// [`prepared_orchestration`] prepared at `path`, with `prompt` as the
    /// coordinator prompt.
    fn prepared_launch(path: &str, prompt: &str) -> PreparedOrchestration {
        PreparedOrchestration {
            path: path.into(),
            prompt: prompt.into(),
            ..prepared_orchestration()
        }
    }

    /// A preparation with `names.len()` roles, the first the start role.
    fn prepared_with_roles(names: &[&str]) -> PreparedOrchestration {
        PreparedOrchestration {
            roles: names
                .iter()
                .enumerate()
                .map(|(index, name)| config_role(name, index == 0))
                .collect(),
            ..prepared_orchestration()
        }
    }

    /// Scenario (PRD #1223 audit F4): the deck spawns the second role and then
    /// never answers its start. The launch stops waiting at the start bound —
    /// on tokio's paused clock, so the fifteen seconds cost none of the test's
    /// wall clock — reconciles the pane, finds the role that landed, and stops
    /// it along with the one already running.
    #[tokio::test(start_paused = true)]
    async fn a_configured_launch_bounds_a_start_the_deck_never_answers_and_stops_what_landed() {
        let daemon = FakeOrchestrationDaemon::new([], Ok(()));
        daemon.start_hangs.lock().unwrap().insert(1);
        daemon
            .reconciliation_results
            .lock()
            .unwrap()
            .push_back(Ok(Some("agent-1".to_string())));
        let began = tokio::time::Instant::now();

        let failure = launch_configured_orchestration(
            &daemon,
            "loop",
            Some("run"),
            &prepared_orchestration(),
            32,
            120,
            "orchestration-wedged-start",
        )
        .await
        .expect_err("a start the deck never answers fails the launch");
        let error = &failure.message;

        assert_eq!(
            began.elapsed(),
            ORCHESTRATION_ROLE_START_TIMEOUT,
            "the start bound is what ended the wait"
        );
        assert!(
            error.contains("failed to start orchestration role builder: the daemon did not answer the start within 15s"),
            "{error}"
        );
        assert!(error.contains("roles already started: planner"), "{error}");
        assert!(
            error.contains("stopped 2 already-started role(s)"),
            "{error}"
        );
        assert!(!error.contains("cleanup uncertainty"), "{error}");
        assert!(failure.unconfirmed_stops.is_empty());
        assert_eq!(
            *daemon.stopped.lock().unwrap(),
            ["agent-1", "agent-0"],
            "the role that landed without a reply is stopped too, newest first"
        );
        assert_eq!(daemon.reconciliation_requests.lock().unwrap().len(), 1);
        assert!(daemon.submissions.lock().unwrap().is_empty());
    }

    /// Scenario (PRD #1223 audit F4): the same wedged start, but the deck does
    /// not list the role afterwards. It may still spawn it once whatever held
    /// the reply clears, so the launch says it cannot vouch for that role
    /// rather than reporting a clean rollback.
    #[tokio::test(start_paused = true)]
    async fn a_configured_launch_reports_a_timed_out_start_it_cannot_find() {
        let daemon = FakeOrchestrationDaemon::new([], Ok(()));
        daemon.start_hangs.lock().unwrap().insert(1);

        let failure = launch_configured_orchestration(
            &daemon,
            "loop",
            Some("run"),
            &prepared_orchestration(),
            32,
            120,
            "orchestration-unlisted",
        )
        .await
        .expect_err("a start the deck never answers fails the launch");
        let error = &failure.message;

        assert!(
            error.contains("stopped 1 already-started role(s)"),
            "{error}"
        );
        assert!(
            error.contains("cleanup uncertainty: the role's start was not answered"),
            "{error}"
        );
        assert!(
            error.contains("if it starts late it will not be stopped"),
            "{error}"
        );
        assert_eq!(*daemon.stopped.lock().unwrap(), ["agent-0"]);
        assert_eq!(
            failure.unconfirmed_stops,
            ["builder"],
            "the role whose start outcome is unknown is carried as data (audit F6)"
        );
    }

    /// Scenario (PRD #1223 audit F4): the fourth role is refused, and of the
    /// three rollback stops the newest is never answered, the middle one is
    /// confirmed and the oldest is refused. Each stop is bounded on its own,
    /// so the rollback reaches all three instead of waiting behind the first,
    /// and the error names EVERY role whose stop it could not confirm.
    #[tokio::test(start_paused = true)]
    async fn a_rollback_bounds_each_stop_and_names_every_role_it_could_not_confirm() {
        let daemon = FakeOrchestrationDaemon::new([], Ok(()));
        daemon.start_results.lock().unwrap().extend([
            Ok("agent-0".to_string()),
            Ok("agent-1".to_string()),
            Ok("agent-2".to_string()),
            refused("tester refused"),
        ]);
        daemon
            .stop_hangs
            .lock()
            .unwrap()
            .insert("agent-2".to_string());
        daemon
            .stop_errors
            .lock()
            .unwrap()
            .insert("agent-0".to_string(), "stop refused".to_string());
        let began = tokio::time::Instant::now();

        let failure = launch_configured_orchestration(
            &daemon,
            "loop",
            Some("run"),
            &prepared_with_roles(&["planner", "builder", "reviewer", "tester"]),
            32,
            120,
            "orchestration-wedged-stop",
        )
        .await
        .expect_err("a refused role fails the launch");
        let error = &failure.message;

        assert_eq!(
            *daemon.stop_attempts.lock().unwrap(),
            ["agent-2", "agent-1", "agent-0"],
            "every started role is asked to stop, newest first, past the wedged one"
        );
        assert_eq!(*daemon.stopped.lock().unwrap(), ["agent-1"]);
        assert_eq!(
            began.elapsed(),
            ORCHESTRATION_ROLE_STOP_TIMEOUT,
            "one wedged stop costs one stop bound, not the rollback"
        );
        assert!(
            error.contains("cleanup could not confirm stop for 2 of 3 already-started role(s)"),
            "{error}"
        );
        assert!(
            error.contains("reviewer (agent-2: the daemon did not answer the stop within 15s)"),
            "{error}"
        );
        assert!(error.contains("planner (agent-0: stop refused)"), "{error}");
        assert_eq!(
            failure.unconfirmed_stops,
            ["reviewer", "planner"],
            "every role whose stop was not confirmed is carried as data, newest first (audit F6)"
        );
    }

    /// Scenario (PRD #1223 U4): an orchestration close over four roles, where
    /// the deck confirms two, refuses one and never answers one. The stops run
    /// CONCURRENTLY — every role is asked, and the whole close costs one stop
    /// bound rather than one per role behind the wedged stop — and the
    /// outcomes line up with the roles: the refused and the unanswered role are
    /// named as unconfirmed with their reasons, and the two confirmed ones are
    /// not.
    #[tokio::test(start_paused = true)]
    async fn closing_an_orchestration_stops_every_role_at_once_and_names_the_unconfirmed() {
        let daemon = FakeOrchestrationDaemon::new([], Ok(()));
        daemon
            .stop_hangs
            .lock()
            .unwrap()
            .insert("agent-1".to_string());
        daemon
            .stop_errors
            .lock()
            .unwrap()
            .insert("agent-2".to_string(), "stop refused".to_string());
        let roles: Vec<StartedRole> = ["planner", "builder", "reviewer", "tester"]
            .iter()
            .enumerate()
            .map(|(index, role)| StartedRole {
                agent_id: format!("agent-{index}"),
                role: role.to_string(),
            })
            .collect();
        let began = tokio::time::Instant::now();

        let stops: Vec<_> = roles.iter().map(|role| (&daemon, role)).collect();
        let outcomes = stop_roles_concurrently(&stops, StopHow::default()).await;

        let mut attempts = daemon.stop_attempts.lock().unwrap().clone();
        attempts.sort();
        assert_eq!(
            attempts,
            ["agent-0", "agent-1", "agent-2", "agent-3"],
            "every role is asked"
        );
        let mut stopped = daemon.stopped.lock().unwrap().clone();
        stopped.sort();
        assert_eq!(stopped, ["agent-0", "agent-3"]);
        assert_eq!(
            began.elapsed(),
            ORCHESTRATION_ROLE_STOP_TIMEOUT,
            "concurrent: one wedged stop costs one bound for the whole close"
        );
        assert_eq!(outcomes.len(), 4, "one outcome per role, aligned");
        assert!(outcomes[0].is_none());
        assert_eq!(
            outcomes[1],
            Some(UnconfirmedStop {
                role: "builder".into(),
                reason: "agent-1: the daemon did not answer the stop within 15s".into(),
            })
        );
        assert_eq!(
            outcomes[2],
            Some(UnconfirmedStop {
                role: "reviewer".into(),
                reason: "agent-2: stop refused".into(),
            })
        );
        assert!(outcomes[3].is_none());
    }

    /// Scenario (PRD #1223 U4, issue #1073): the webview sends a `stop_agent`,
    /// a `stop_orchestration` or a `stop_daemon` that names no deck. All three
    /// fail to decode, for `start_agent`'s reason — a stop must never fall back
    /// to the selection.
    #[test]
    fn a_stop_without_a_deck_does_not_decode() {
        for action in [
            serde_json::json!({"type": "stop_agent", "agentId": "7"}),
            serde_json::json!({"type": "stop_orchestration", "roles": [{"agentId": "7", "name": "planner"}]}),
            serde_json::json!({"type": "stop_daemon"}),
            serde_json::json!({"type": "stop_daemon", "force": false}),
        ] {
            assert!(
                serde_json::from_value::<DesktopAction>(action.clone()).is_err(),
                "{action} must not decode"
            );
        }
        assert!(matches!(
            serde_json::from_value::<DesktopAction>(serde_json::json!({"type": "stop_agent", "deckId": "deck-000000000000dec1", "agentId": "7"})),
            Ok(DesktopAction::StopAgent { deck_id, agent_id, .. }) if deck_id == "deck-000000000000dec1" && agent_id == "7"
        ));
        assert!(matches!(
            serde_json::from_value::<DesktopAction>(serde_json::json!({"type": "stop_daemon", "deckId": "deck-000000000000dec1"})),
            Ok(DesktopAction::StopDaemon { deck_id, force: false }) if deck_id == "deck-000000000000dec1"
        ));
    }

    /// Scenario (issue #1958): the webview's "…, keep worktree" buttons send
    /// `keepWorktree: true` on a `stop_agent` and a `stop_orchestration`, and
    /// both decode with the keep; every action sent without the field — what
    /// every caller sent before — decodes as an ordinary close.
    #[test]
    fn a_stop_decodes_its_keep_worktree_and_defaults_to_an_ordinary_close() {
        let keep = |action: serde_json::Value| match serde_json::from_value::<DesktopAction>(action)
        {
            Ok(DesktopAction::StopAgent { keep_worktree, .. })
            | Ok(DesktopAction::StopOrchestration { keep_worktree, .. }) => keep_worktree,
            _ => panic!("a stop decodes"),
        };
        let agent = serde_json::json!({"type": "stop_agent", "deckId": "deck-000000000000dec1", "agentId": "7"});
        let orchestration = serde_json::json!({"type": "stop_orchestration", "deckId": "deck-000000000000dec1", "roles": [{"agentId": "7", "name": "planner"}]});
        for action in [agent, orchestration] {
            assert!(
                !keep(action.clone()),
                "{action}: absent is an ordinary close"
            );
            let mut kept = action.clone();
            kept["keepWorktree"] = true.into();
            assert!(keep(kept), "{action}: the keep decodes");
        }
    }

    /// Scenario (issue #1958): the close preview reaches the webview as
    /// `{kept, keepWorktree}` — `null` for each when there is nothing to say,
    /// which is what an older deck, or one past the bound, gives.
    #[test]
    fn the_close_preview_report_reaches_the_webview_in_its_own_words() {
        assert_eq!(
            serde_json::to_value(crate::dto::WorktreeCloseReport::default()).unwrap(),
            serde_json::json!({"kept": null, "keepWorktree": null})
        );
        let report = crate::dto::WorktreeCloseReport {
            kept: Some(dot_agent_deck::daemon_protocol::KeptWorktree {
                path: "/w/unit".into(),
                confirmed_dirty: true,
                on_request: false,
                nested_worktrees: Vec::new(),
            }),
            keep_worktree: Some("/w/unit".into()),
        };
        assert_eq!(
            serde_json::to_value(report).unwrap(),
            serde_json::json!({"kept": {"path": "/w/unit", "confirmed_dirty": true}, "keepWorktree": "/w/unit"})
        );
    }

    /// Scenario (issue #1958): an orchestration close that keeps the worktree
    /// asks EVERY role's stop to keep it, and a close without the keep asks
    /// none.
    #[tokio::test]
    async fn closing_an_orchestration_keeping_its_worktree_keeps_on_every_role() {
        let roles: Vec<StartedRole> = ["planner", "builder", "reviewer"]
            .iter()
            .enumerate()
            .map(|(index, role)| StartedRole {
                agent_id: format!("agent-{index}"),
                role: role.to_string(),
            })
            .collect();
        for keep in [true, false] {
            let how = StopHow::new(keep, crate::dto::ClosingWork::Unasked, &[], "");
            let daemon = FakeOrchestrationDaemon::new([], Ok(()));
            let stops: Vec<_> = roles.iter().map(|role| (&daemon, role)).collect();
            let outcomes = stop_roles_concurrently(&stops, how).await;
            assert!(outcomes.iter().all(Option::is_none));
            let mut kept = daemon.kept_stops.lock().unwrap().clone();
            kept.sort();
            let expected: &[&str] = if keep {
                &["agent-0", "agent-1", "agent-2"]
            } else {
                &[]
            };
            assert_eq!(kept, expected, "keep {keep}");
        }
    }

    /// Scenario (PRD #1223 audit V5): a real `DaemonClient` against a scripted
    /// deck that takes the start's connection, READS the request and then drops
    /// it without answering — the lost reply of a request the deck may well
    /// have acted on. The failure must classify as indeterminate, so the
    /// reconciliation that follows reports a role it cannot find as cleanup it
    /// could not confirm. The same deck's `ok: false` refusal of the next start
    /// must classify as definitive: the deck answered, so nothing is pending.
    ///
    /// Only the classification is exercised here; what the launch then does
    /// with it is `an_indeterminate_start_the_deck_does_not_list_is_reported_as_unconfirmed`.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_start_whose_connection_drops_is_indeterminate_and_a_refusal_is_not() {
        use dot_agent_deck::daemon_protocol::{
            AttachResponse, DAEMON_CAPABILITIES, KIND_REQ, KIND_RESP, PROTOCOL_VERSION, read_frame,
            write_frame,
        };
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("a scratch dir for the socket");
        let socket = dir.path().join("s");
        let listener = tokio::net::UnixListener::bind(&socket).expect("bind the scripted deck");
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))
            .expect("restate 0o600 on the socket inode");
        // `start_prepared_role` re-handshakes before every start, and sends
        // the start on the hello's own connection when the hello asked to keep
        // it open (`hello-follow-on`, which this deck advertises, so it honours
        // it as the daemon does: PRD #2662 M3, review NN1). So the script is:
        // hello, the start that is dropped, hello, the start that is refused.
        let deck = tokio::spawn(async move {
            let mut answered_starts = 0usize;
            let mut kept: Option<(
                tokio::net::unix::OwnedReadHalf,
                tokio::net::unix::OwnedWriteHalf,
            )> = None;
            loop {
                let (mut reader, mut writer) = match kept.take() {
                    Some(halves) => halves,
                    None => {
                        let Ok((stream, _peer)) = listener.accept().await else {
                            return;
                        };
                        stream.into_split()
                    }
                };
                let Ok(Some((KIND_REQ, payload))) = read_frame(&mut reader).await else {
                    continue;
                };
                let request: serde_json::Value =
                    serde_json::from_slice(&payload).unwrap_or_default();
                if request["op"] == "hello" {
                    let mut reply = AttachResponse::hello(PROTOCOL_VERSION);
                    reply.capabilities = Some(
                        DAEMON_CAPABILITIES
                            .iter()
                            .map(|capability| (*capability).to_string())
                            .collect(),
                    );
                    let encoded = serde_json::to_vec(&reply).expect("serialize the hello");
                    let _ = write_frame(&mut writer, KIND_RESP, &encoded).await;
                    if request["follow_on"] == true {
                        kept = Some((reader, writer));
                    }
                    continue;
                }
                answered_starts += 1;
                if answered_starts == 1 {
                    // The request was read and the connection goes away with no
                    // reply — the deck may have started the role.
                    drop(writer);
                    continue;
                }
                let encoded = serde_json::to_vec(&AttachResponse::err("builder refused"))
                    .expect("serialize the refusal");
                let _ = write_frame(&mut writer, KIND_RESP, &encoded).await;
            }
        });

        let client = DaemonClient::new(socket);
        let options = || StartAgentOptions {
            command: None,
            cwd: Some("/canonical/project".into()),
            display_name: Some("builder".into()),
            rows: 24,
            cols: 80,
            env: vec![(DOT_AGENT_DECK_PANE_ID.into(), mint_desktop_pane_id())],
            tab_membership: None,
            agent_type: None,
            seed: None,
        };

        let dropped = OrchestrationDaemon::start_configured_role(
            &client,
            options(),
            "prep-token-1",
            Default::default(),
        )
        .await
        .expect_err("a dropped connection is a failed start");
        let answered = OrchestrationDaemon::start_configured_role(
            &client,
            options(),
            "prep-token-1",
            Default::default(),
        )
        .await
        .expect_err("the deck refused this one");
        deck.abort();

        assert!(
            dropped.indeterminate,
            "a start whose reply was lost may still have been acted on: {}",
            dropped.message
        );
        assert!(
            dropped
                .message
                .contains("closed connection before sending RESP"),
            "the dropped connection is what failed, not something earlier: {}",
            dropped.message
        );
        assert!(
            !answered.indeterminate,
            "a refusal the deck composed means it started nothing: {}",
            answered.message
        );
        assert!(
            answered.message.contains("builder refused"),
            "{}",
            answered.message
        );
    }

    /// Scenario (PRD #2662 M5b, review RQ2-3): a person is asked about agent
    /// 1's unsaved work, and while the question is open agent 1 ends and agent
    /// 2 takes over its pane. Stop anyway reaches a scripted deck as one stop
    /// of agent 1, discarding its work, which the deck answers "not found":
    /// the close counts agent 1 as stopped, and agent 2, which nobody was
    /// asked about, is sent nothing at all, so its work is kept.
    #[cfg(unix)]
    #[tokio::test]
    async fn work_003_stop_anyway_never_reaches_an_agent_that_replaced_the_one_asked_about() {
        use dot_agent_deck::daemon_protocol::{
            AttachResponse, CAP_HELLO_FOLLOW_ON, CAP_SUBSTRATE_WORK, KIND_REQ, KIND_RESP,
            PROTOCOL_VERSION, read_frame, write_frame,
        };
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("a scratch dir for the socket");
        let socket = dir.path().join("s");
        let listener = tokio::net::UnixListener::bind(&socket).expect("bind the scripted deck");
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))
            .expect("restate 0o600 on the socket inode");
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
        let recorded = heard.clone();
        let deck = tokio::spawn(async move {
            let mut kept: Option<(
                tokio::net::unix::OwnedReadHalf,
                tokio::net::unix::OwnedWriteHalf,
            )> = None;
            loop {
                let (mut reader, mut writer) = match kept.take() {
                    Some(halves) => halves,
                    None => {
                        let Ok((stream, _peer)) = listener.accept().await else {
                            return;
                        };
                        stream.into_split()
                    }
                };
                let Ok(Some((KIND_REQ, payload))) = read_frame(&mut reader).await else {
                    continue;
                };
                let request: serde_json::Value =
                    serde_json::from_slice(&payload).unwrap_or_default();
                if request["op"] == "hello" {
                    let mut reply = AttachResponse::hello(PROTOCOL_VERSION);
                    reply.capabilities = Some(vec![
                        CAP_SUBSTRATE_WORK.to_string(),
                        CAP_HELLO_FOLLOW_ON.to_string(),
                    ]);
                    let encoded = serde_json::to_vec(&reply).expect("serialize the hello");
                    let _ = write_frame(&mut writer, KIND_RESP, &encoded).await;
                    if request["follow_on"] == true {
                        kept = Some((reader, writer));
                    }
                    continue;
                }
                recorded.lock().unwrap().push(request.clone());
                // Agent 1 ended while the person was asked; agent 2 now runs
                // in its pane, and a stop of it would succeed.
                let reply = if request["op"] == "stop-agent" && request["id"] == "1" {
                    AttachResponse::err("Agent 1 not found")
                } else {
                    AttachResponse::err("unexpected request")
                };
                let encoded = serde_json::to_vec(&reply).expect("serialize the reply");
                let _ = write_frame(&mut writer, KIND_RESP, &encoded).await;
            }
        });

        let client = DaemonClient::new(socket);
        let discard = vec!["1".to_string()];
        let how = StopHow::new(false, crate::dto::ClosingWork::Discard, &discard, "1");
        let stopped = how.stop(&client, "1").await;
        deck.abort();

        stopped.expect("an agent that ended while the person was asked counts as stopped");
        let heard = heard.lock().unwrap().clone();
        assert_eq!(
            heard,
            vec![serde_json::json!({"op": "stop-agent", "id": "1", "discard_work": true})],
            "one stop, of the agent the person was asked about, and nothing for its replacement"
        );
    }

    /// Scenario (PRD #1223 audit V5): a configured role's start fails with its
    /// reply LOST rather than refused — the request may have reached the deck —
    /// and the reconciliation that follows lists nothing. The launch cannot say
    /// that role did not start, so it reports it as cleanup it could not
    /// confirm, exactly as it does for a start that timed out. A start the deck
    /// ANSWERED with a refusal in the same shape reports no such uncertainty,
    /// which is the half that keeps the warning meaningful.
    #[tokio::test]
    async fn an_indeterminate_start_the_deck_does_not_list_is_reported_as_unconfirmed() {
        for (script, expected_uncertainty) in [
            (lost("the connection closed before the reply"), true),
            (refused("builder refused"), false),
        ] {
            let daemon = FakeOrchestrationDaemon::new([], Ok(()));
            daemon
                .start_results
                .lock()
                .unwrap()
                .extend([Ok("agent-0".to_string()), script]);

            let failure = launch_configured_orchestration(
                &daemon,
                "loop",
                Some("run"),
                &prepared_orchestration(),
                32,
                120,
                "orchestration-indeterminate",
            )
            .await
            .unwrap_err();

            // Either way the deck was asked, and the role it did start was
            // stopped: only the report about the role that failed differs.
            assert_eq!(daemon.reconciliation_requests.lock().unwrap().len(), 1);
            assert_eq!(*daemon.stopped.lock().unwrap(), ["agent-0"]);
            assert_eq!(
                failure.message.contains("cleanup uncertainty"),
                expected_uncertainty,
                "{}",
                failure.message
            );
            assert_eq!(
                failure.unconfirmed_stops,
                if expected_uncertainty {
                    vec!["builder".to_string()]
                } else {
                    Vec::new()
                },
                "{}",
                failure.message
            );
        }
    }

    /// Scenario (PRD #1223 audit V2): an orchestration launch's composite failure — the
    /// deck refuses the second role as `stale-preparation` after the first had
    /// started, and the rollback's stop of the first is refused. The sentence
    /// carries the refusal code the webview translates into "Nothing was
    /// started", so the role that may still be running has to arrive as data
    /// for the webview to put the cleanup warning first.
    #[tokio::test]
    async fn an_orchestration_launch_carries_the_roles_its_rollback_could_not_stop_as_data() {
        let daemon = FakeOrchestrationDaemon::new(std::iter::empty(), Ok(()));
        daemon.start_results.lock().unwrap().extend([
            Ok("agent-0".to_string()),
            refused(&format!(
                "{}: the coordinator context changed since it was prepared",
                dot_agent_deck::daemon_protocol::PROJECT_ERR_STALE_PREPARATION
            )),
        ]);
        daemon
            .stop_errors
            .lock()
            .unwrap()
            .insert("agent-0".to_string(), "stop refused".to_string());

        let failure = launch_configured_orchestration(
            &daemon,
            "loop",
            None,
            &prepared_launch("/tmp/project", "coordinator prompt"),
            32,
            120,
            "orchestration-1",
        )
        .await
        .unwrap_err();

        assert!(
            failure.message.contains("stale-preparation: "),
            "{}",
            failure.message
        );
        assert!(
            failure
                .message
                .contains("cleanup could not confirm stop for 1 of 1 already-started role(s)"),
            "{}",
            failure.message
        );
        assert_eq!(failure.unconfirmed_stops, ["planner"]);
        // What `desktop_run_action` rejects with for it: the structured shape,
        // not a bare string the webview would have to classify by substring.
        let message = failure.message.clone();
        match crate::dto::DesktopActionError::launch(failure.message, failure.unconfirmed_stops) {
            crate::dto::DesktopActionError::LaunchCleanup(cleanup) => {
                assert_eq!(cleanup.message, message);
                assert_eq!(cleanup.unconfirmed_stops, ["planner"]);
            }
            other => panic!(
                "a launch with an unconfirmed stop must reject with the structured shape: {other:?}"
            ),
        }
    }

    /// PRD #1666 S5: a coordinator that announces nothing gets its context the
    /// same way — posted at once, with no readiness timeout to sit out.
    #[tokio::test]
    async fn a_hookless_coordinator_is_posted_without_a_readiness_wait() {
        let daemon = FakeOrchestrationDaemon::new([Ok(())], Ok(()));

        launch_configured_orchestration(
            &daemon,
            "loop",
            None,
            &prepared_launch("/tmp/project", "coordinator prompt"),
            32,
            120,
            "orchestration-1",
        )
        .await
        .unwrap();

        let submissions = daemon.submissions.lock().unwrap();
        assert_eq!(submissions.len(), 1);
    }

    /// PRD #1666 S5: a context post the deck refuses ends the launch, and every
    /// role it started is stopped, last first. The post is not retried.
    #[tokio::test]
    async fn a_refused_context_post_rolls_back_every_started_role_in_reverse_order() {
        let daemon =
            FakeOrchestrationDaemon::new(std::iter::empty(), Err("no live target".to_string()));

        let failure = launch_configured_orchestration(
            &daemon,
            "loop",
            None,
            &prepared_launch("/tmp/project", "coordinator prompt"),
            32,
            120,
            "orchestration-1",
        )
        .await
        .unwrap_err();
        let error = &failure.message;

        assert!(
            error.contains("was not posted"),
            "unexpected error: {error}"
        );
        assert!(error.contains("stopped 2 already-started role(s)"));
        assert_eq!(
            *daemon.stopped.lock().unwrap(),
            ["agent-1".to_string(), "agent-0".to_string()]
        );
        assert_eq!(daemon.submissions.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn lost_start_response_reconciles_failed_pane_before_rollback() {
        let daemon = FakeOrchestrationDaemon::new(std::iter::empty(), Ok(()));
        daemon
            .start_results
            .lock()
            .unwrap()
            .extend([Ok("agent-builder".to_string()), lost("start response lost")]);
        daemon
            .reconciliation_results
            .lock()
            .unwrap()
            .push_back(Ok(Some("agent-planner".to_string())));
        // The start role second, so the role whose reply is lost is the one
        // the coordinator prompt would have gone to.
        let prepared = PreparedOrchestration {
            roles: vec![config_role("builder", false), config_role("planner", true)],
            ..prepared_orchestration()
        };

        let failure = launch_configured_orchestration(
            &daemon,
            "loop",
            None,
            &prepared,
            32,
            120,
            "orchestration-1",
        )
        .await
        .unwrap_err();
        let error = &failure.message;

        assert!(error.contains("start response lost"));
        assert!(error.contains("stopped 2 already-started role(s)"));
        assert!(!error.contains("cleanup uncertainty"));
        assert!(failure.unconfirmed_stops.is_empty());
        assert_eq!(
            *daemon.stopped.lock().unwrap(),
            ["agent-planner".to_string(), "agent-builder".to_string()]
        );
        let started = daemon.started.lock().unwrap();
        let failed_pane_id = started[1]
            .env
            .iter()
            .find(|(key, _)| key == DOT_AGENT_DECK_PANE_ID)
            .map(|(_, value)| value.clone())
            .unwrap();
        drop(started);
        assert_eq!(
            *daemon.reconciliation_requests.lock().unwrap(),
            [(failed_pane_id, "orchestration-1".to_string())]
        );
    }

    #[tokio::test]
    async fn failed_start_reconciliation_reports_cleanup_uncertainty() {
        let daemon = FakeOrchestrationDaemon::new(std::iter::empty(), Ok(()));
        daemon
            .start_results
            .lock()
            .unwrap()
            .push_back(lost("start response lost"));
        daemon
            .reconciliation_results
            .lock()
            .unwrap()
            .push_back(Err("list-agents unavailable".to_string()));

        let failure = launch_configured_orchestration(
            &daemon,
            "loop",
            None,
            &prepared_launch("/tmp/project", "coordinator prompt"),
            32,
            120,
            "orchestration-1",
        )
        .await
        .unwrap_err();
        let error = &failure.message;

        assert!(error.contains("cleanup uncertainty"));
        assert!(error.contains("list-agents unavailable"));
        assert!(error.contains("stopped 0 already-started role(s)"));
        assert_eq!(failure.unconfirmed_stops, ["planner"]);
        assert!(daemon.stopped.lock().unwrap().is_empty());
        assert_eq!(daemon.reconciliation_requests.lock().unwrap().len(), 1);
    }

    #[test]
    fn explicit_daemon_start_requires_a_connected_snapshot() {
        let disconnected = crate::dto::disconnected_snapshot(
            &crate::local_deck::local_endpoint(),
            "daemon start timed out",
        );
        assert!(ensure_explicit_start_connected(false, &disconnected).is_ok());
        assert_eq!(
            ensure_explicit_start_connected(true, &disconnected).unwrap_err(),
            "daemon start timed out"
        );

        let mut connected = disconnected;
        connected.connection.status = ConnectionStatus::Connected;
        connected.connection.error = None;
        assert!(ensure_explicit_start_connected(true, &connected).is_ok());
    }

    /// PRD #2557, rounds 10 and 11 of the 2026-11-28 review: a control press
    /// against a daemon that took the connection and never answers settles
    /// naming the bound, marked unanswered rather than refused (the daemon may
    /// still send it), instead of a press the webview waits on forever. A
    /// refusal the daemon answers is not marked.
    #[tokio::test(start_paused = true)]
    async fn fleet_control_press_is_bounded_by_the_deck_reply_timeout() {
        let stalled = std::future::pending::<
            Result<GatedQuery<dot_agent_deck::fleet_view_store::FleetControlResult>, ClientError>,
        >();
        let outcome = tokio::time::timeout(Duration::from_secs(600), fleet_control_answer(stalled))
            .await
            .expect("a control press must bound its own wait for the daemon");
        let error = outcome.expect_err("a press the daemon never answered is not confirmed");
        assert!(
            error.starts_with(&format!("{FLEET_CONTROL_UNANSWERED}: ")),
            "marked unanswered, not refused, so the webview shows it as uncertain: {error}"
        );
        assert!(error.contains("FleetControl"), "names the verb: {error}");
        assert!(
            error.contains(
                &crate::daemon_bridge::DECK_REPLY_TIMEOUT
                    .as_secs()
                    .to_string()
            ),
            "names the bound it exceeded: {error}"
        );

        let answered = fleet_control_answer(async {
            Ok::<_, ClientError>(GatedQuery::Answered(
                dot_agent_deck::fleet_view_store::FleetControlResult {
                    message_id: "m-1".to_string(),
                },
            ))
        })
        .await;
        assert_eq!(answered.as_deref(), Ok("m-1"));
        let unsupported = fleet_control_answer(async {
            Ok::<GatedQuery<dot_agent_deck::fleet_view_store::FleetControlResult>, ClientError>(
                GatedQuery::Unsupported,
            )
        })
        .await;
        assert_eq!(unsupported.unwrap_err(), FLEET_VIEW_UNSUPPORTED);
        let refused = fleet_control_answer(async {
            Err::<GatedQuery<dot_agent_deck::fleet_view_store::FleetControlResult>, _>(
                ClientError::Server("fleet-control: deck_busy: the deck was too busy".to_string()),
            )
        })
        .await
        .unwrap_err();
        assert!(
            !refused.starts_with(FLEET_CONTROL_UNANSWERED),
            "a refusal the deck answered is not uncertain: {refused}"
        );
    }

    /// Issue #2616: a message send answers the message id, names a daemon
    /// without messages from Fleet in its own words, and is unanswered as a press
    /// is when its reply was lost.
    #[tokio::test]
    async fn fleet_message_answers_like_a_control_with_its_own_unsupported() {
        type Reply =
            Result<GatedQuery<dot_agent_deck::fleet_view_store::FleetControlResult>, ClientError>;
        let answered = fleet_message_answer(async {
            Ok(GatedQuery::Answered(
                dot_agent_deck::fleet_view_store::FleetControlResult {
                    message_id: "m-1".to_string(),
                },
            )) as Reply
        })
        .await;
        assert_eq!(answered.as_deref(), Ok("m-1"));
        let unsupported =
            fleet_message_answer(async { Ok(GatedQuery::Unsupported) as Reply }).await;
        assert_eq!(unsupported.unwrap_err(), FLEET_VIEW_MESSAGE_UNSUPPORTED);
        let lost = fleet_message_answer(async {
            Err(ClientError::Unanswered("reply cut off".into())) as Reply
        })
        .await
        .unwrap_err();
        assert!(lost.starts_with(FLEET_CONTROL_UNANSWERED), "{lost}");
    }

    /// PRD #2557, round 13 of the 2026-11-28 review: a press whose reply was
    /// lost after it was sent — the connection broke, or the reply was cut
    /// off or malformed — is marked unanswered like one that timed out, since
    /// the daemon may have sent it. A refusal the daemon answered, and a
    /// failure to connect before anything was sent, are not.
    #[tokio::test]
    async fn fleet_control_press_lost_after_the_send_is_unanswered_and_a_refusal_is_not() {
        type Reply =
            Result<GatedQuery<dot_agent_deck::fleet_view_store::FleetControlResult>, ClientError>;
        let lost = fleet_control_answer(async {
            Err::<_, ClientError>(ClientError::Unanswered(
                "malformed daemon response: daemon closed connection before sending RESP".into(),
            )) as Reply
        })
        .await
        .unwrap_err();
        assert!(
            lost.starts_with(&format!("{FLEET_CONTROL_UNANSWERED}: ")),
            "a reply lost after the send is uncertain, not refused: {lost}"
        );
        assert!(
            lost.contains("closed connection"),
            "keeps the transport's words: {lost}"
        );

        let refused = fleet_control_answer(async {
            Err::<_, ClientError>(ClientError::Server(
                "the view this control was pressed in is no longer shown; nothing was sent".into(),
            )) as Reply
        })
        .await
        .unwrap_err();
        assert!(
            !refused.starts_with(FLEET_CONTROL_UNANSWERED),
            "an answered refusal is not sent, not uncertain: {refused}"
        );
        assert!(refused.contains("no longer shown"), "{refused}");

        let unreachable = fleet_control_answer(async {
            Err::<_, ClientError>(ClientError::Io(std::io::Error::new(
                std::io::ErrorKind::ConnectionRefused,
                "connection refused",
            ))) as Reply
        })
        .await
        .unwrap_err();
        assert!(
            !unreachable.starts_with(FLEET_CONTROL_UNANSWERED),
            "a press that never left is not uncertain: {unreachable}"
        );
    }
    /// Issue #2620: a Fleet press goes the typed way when the daemon offers
    /// it, and the inbox verb only when the client library answers
    /// `Unsupported` (sending nothing). An accepted typed press answers its
    /// delivery id, a refused one the daemon's sentence and never the inbox
    /// verb, and a lost answer is unanswered with the typed mark in front.
    #[tokio::test]
    async fn fleet_press_is_typed_when_offered_and_falls_back_only_when_unsupported() {
        use dot_agent_deck::fleet_view_store::FleetControlResult;
        use dot_agent_deck::typed_delivery::{OUTCOME_ACCEPTED, OUTCOME_REFUSED, TypedPressResult};
        type Inbox = Result<GatedQuery<FleetControlResult>, ClientError>;
        let inbox_called = std::sync::atomic::AtomicUsize::new(0);
        let inbox = || {
            inbox_called.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async {
                Ok(GatedQuery::Answered(FleetControlResult {
                    message_id: "m-inbox".into(),
                })) as Inbox
            }
        };
        let accepted = typed_or_inbox(
            async {
                Ok(GatedQuery::Answered(TypedPressResult {
                    request_id: "r".into(),
                    outcome: OUTCOME_ACCEPTED.into(),
                    delivery_id: Some("t-1".into()),
                    ..TypedPressResult::default()
                }))
            },
            inbox,
        )
        .await;
        assert!(matches!(accepted, Ok(GatedQuery::Answered(ref r)) if r.message_id == "t-1"));
        let refused = typed_or_inbox(
            async {
                Ok(GatedQuery::Answered(TypedPressResult {
                    request_id: "r".into(),
                    outcome: OUTCOME_REFUSED.into(),
                    message: Some("the view is no longer shown; nothing was sent".into()),
                    ..TypedPressResult::default()
                }))
            },
            inbox,
        )
        .await;
        assert!(
            matches!(refused, Err(ClientError::Server(ref why)) if why.contains("no longer shown"))
        );
        assert_eq!(inbox_called.load(std::sync::atomic::Ordering::SeqCst), 0);
        let older = typed_or_inbox(async { Ok(GatedQuery::Unsupported) }, inbox).await;
        assert!(matches!(older, Ok(GatedQuery::Answered(ref r)) if r.message_id == "m-inbox"));
        assert_eq!(inbox_called.load(std::sync::atomic::Ordering::SeqCst), 1);
        let lost = fleet_control_answer(typed_or_inbox(
            async { Err(ClientError::Unanswered("connection reset".into())) },
            inbox,
        ))
        .await
        .unwrap_err();
        assert!(
            lost.starts_with(&format!(
                "{FLEET_CONTROL_UNANSWERED}: {FLEET_TYPED_UNANSWERED} "
            )),
            "{lost}"
        );
        assert!(lost.contains("connection reset"), "{lost}");
    }

    /// Issue #2620: Cancel answers nothing when the deck cancelled the
    /// waiting press, the deck's sentence when it could not, and says there
    /// is nothing to cancel on a daemon that types no presses.
    #[test]
    fn cancel_typed_press_reads_the_decks_answer() {
        use dot_agent_deck::typed_delivery::{OUTCOME_ACCEPTED, OUTCOME_REFUSED, TypedPressResult};
        assert_eq!(
            typed_cancel_answer(GatedQuery::Answered(TypedPressResult {
                outcome: OUTCOME_ACCEPTED.into(),
                ..TypedPressResult::default()
            })),
            Ok(())
        );
        let late = typed_cancel_answer(GatedQuery::Answered(TypedPressResult {
            outcome: OUTCOME_REFUSED.into(),
            message: Some("the deck has already typed this press".into()),
            ..TypedPressResult::default()
        }))
        .unwrap_err();
        assert!(late.contains("already typed"), "{late}");
        assert!(
            typed_cancel_answer(GatedQuery::Unsupported)
                .unwrap_err()
                .contains("nothing to cancel")
        );
    }

    /// Issue #2620 (review D1): Check again's lookup reads the deck's answer
    /// as accepted (with the press's state now), refused (with its reason),
    /// unknown, a restarted deck, or a deck that cannot be asked; a failure
    /// to ask is an error, which says nothing about the press.
    #[test]
    fn typed_press_status_reads_the_decks_answer() {
        use crate::dto::{
            TYPED_STATUS_ACCEPTED, TYPED_STATUS_REFUSED, TYPED_STATUS_RESTARTED,
            TYPED_STATUS_UNKNOWN, TYPED_STATUS_UNSUPPORTED,
        };
        use dot_agent_deck::typed_delivery::{
            OUTCOME_ACCEPTED, OUTCOME_REFUSED, OUTCOME_UNKNOWN, TypedPressResult, TypedState,
        };
        let accepted = typed_status_answer(Ok(GatedQuery::Answered(TypedPressResult {
            outcome: OUTCOME_ACCEPTED.into(),
            state: Some(TypedState::Waiting),
            ..TypedPressResult::default()
        })))
        .unwrap();
        assert_eq!(accepted.outcome, TYPED_STATUS_ACCEPTED);
        assert_eq!(accepted.typed_state.as_deref(), Some("waiting"));
        let refused = typed_status_answer(Ok(GatedQuery::Answered(TypedPressResult {
            outcome: OUTCOME_REFUSED.into(),
            message: Some("the view is stale".into()),
            ..TypedPressResult::default()
        })))
        .unwrap();
        assert_eq!(refused.outcome, TYPED_STATUS_REFUSED);
        assert_eq!(refused.message.as_deref(), Some("the view is stale"));
        assert_eq!(
            typed_status_answer(Ok(GatedQuery::Answered(TypedPressResult {
                outcome: OUTCOME_UNKNOWN.into(),
                ..TypedPressResult::default()
            })))
            .unwrap()
            .outcome,
            TYPED_STATUS_UNKNOWN
        );
        assert_eq!(
            typed_status_answer(Ok(GatedQuery::Unsupported))
                .unwrap()
                .outcome,
            TYPED_STATUS_UNSUPPORTED
        );
        assert_eq!(
            typed_status_answer(Err(ClientError::DaemonRestarted))
                .unwrap()
                .outcome,
            TYPED_STATUS_RESTARTED
        );
        assert!(typed_status_answer(Err(ClientError::Unanswered("cut off".into()))).is_err());
    }

    /// PRD #2737: a Fleet page's link button hands the browser only an
    /// absolute http(s) address with a host and no credentials.
    #[test]
    fn a_fleet_page_link_opens_only_a_web_address() {
        assert_eq!(
            fleet_page_address("https://example.com/notes?a=1")
                .unwrap()
                .as_str(),
            "https://example.com/notes?a=1"
        );
        assert!(fleet_page_address("http://example.com").is_ok());
        for refused in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "/relative",
            "ftp://example.com",
            "https://user:pw@example.com",
            "",
        ] {
            assert!(fleet_page_address(refused).is_err(), "{refused}");
        }
        assert!(fleet_page_address(&format!("https://example.com/{}", "a".repeat(5000))).is_err());
        // Under the bound as named, over it once percent-encoded.
        let encoded = format!("https://example.com/{}", "\u{e9}".repeat(1500));
        assert!(encoded.len() <= FLEET_PAGE_URL_MAX_BYTES);
        assert!(fleet_page_address(&encoded).is_err());
    }
}
