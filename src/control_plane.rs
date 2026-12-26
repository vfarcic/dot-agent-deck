//! What an agent can reach on the deck's control plane (PRD #1886, part A).
//!
//! The design is `docs/develop/agent-control-plane.md`; the section numbers
//! below are that page's.
//!
//! - [`PaneKind`]: whether the daemon started a pane as an agent's or as a
//!   person's plain shell, fixed at spawn from the path that started it
//!   (section 2.3) and never inferred from the mutable display type.
//! - [`EndpointClass`]: which of the two attach listeners a connection came
//!   in on, fixed when the listener is bound (section 4.6).
//! - [`CallerClass`]: who is calling on one attach connection, decided once
//!   when the connection is accepted (section 2.1).
//! - [`agent_access`]: what an agent caller may ask, one exhaustive `match`
//!   over [`AttachRequest`] (section 3.1).
//! - [`agent_directory`]: the `ListAgents` reply an agent caller gets, built
//!   from an allowlist (section 5.4).
//! - [`resolve_agent_endpoint`]: the agent endpoint's path, derived from the
//!   client endpoint's once at the daemon's startup (section 4.3).
//!
//! This is cooperative containment, not agent-proof authorization (section
//! 2.5): it holds for an agent exactly as far as its processes stay in the
//! pane the deck put them in.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::agent_pty::{AgentRecord, TabMembership};
use crate::daemon_protocol::{AttachRequest, AttachResponse};
use crate::event::AgentType;

/// What kind of pane the daemon started (design 2.3).
///
/// Decided by the daemon at the spawn site, before the fork, from the path
/// that started the pane, stored on the pane's record and in its launch
/// record, and replayed by every later spawn of that pane (a respawn, a start
/// over, a restore). Never read from [`AgentRecord::agent_type`], which a hook
/// can change after the spawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PaneKind {
    /// An agent's pane: its callers get the agent set, except on a host where
    /// the walk cannot place them (design 2.2, `Unsupported`).
    Agent,
    /// A person's plain shell pane: its callers are the person.
    PersonShell,
}

impl PaneKind {
    /// The kind of a pane a client (the TUI, the desktop app, a CLI outside
    /// the deck) starts with `StartAgent` / `StartPreparedAgent`: a person's
    /// shell only when neither its agent type nor its command names a
    /// recognised agent ([`AgentType::from_command`], as the spawn itself
    /// resolves an absent type) and it carries no orchestration seat and no
    /// authoring kind. Every other spawn path forces [`PaneKind::Agent`].
    pub fn for_client_start(
        agent_type: Option<&AgentType>,
        command: Option<&str>,
        tab_membership: Option<&TabMembership>,
        authoring: bool,
    ) -> Self {
        let named = |t: &AgentType| *t != AgentType::None;
        let names_agent = agent_type.is_some_and(named)
            || AgentType::from_command(command).is_some_and(|t| named(&t));
        let orchestration = matches!(tab_membership, Some(TabMembership::Orchestration { .. }));
        if names_agent || orchestration || authoring {
            PaneKind::Agent
        } else {
            PaneKind::PersonShell
        }
    }

    /// The one-time migration of a launch record an older daemon wrote with no
    /// kind (design 2.3): classified from its frozen spawn-time fields only,
    /// as [`PaneKind::Agent`] unless every one of them says "a person's
    /// shell". `dispatched` is whether the record served a dispatched unit or
    /// a scheduled fire, which the deck starts only as agents. `command` is
    /// the record's command, read as [`Self::for_client_start`] reads it.
    pub fn migrate(
        agent_type: Option<&AgentType>,
        command: Option<&str>,
        tab_membership: Option<&TabMembership>,
        dispatched: bool,
    ) -> Self {
        if dispatched {
            return PaneKind::Agent;
        }
        Self::for_client_start(agent_type, command, tab_membership, false)
    }
}

/// Which attach listener a connection was accepted on (design 4.6). Fixed
/// when the listener is bound; nothing derives it from a path afterwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointClass {
    /// The endpoint the TUI and the desktop app use.
    Client,
    /// The endpoint agent panes are handed: it serves the agent set only.
    Agent,
}

impl EndpointClass {
    /// The name the refusal log uses.
    pub fn log_name(self) -> &'static str {
        match self {
            EndpointClass::Client => "client",
            EndpointClass::Agent => "agent",
        }
    }
}

/// Why the process walk could not place a client-endpoint caller, in the
/// cases that refuse it client-only requests (design 2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnverifiedReason {
    /// The connecting process was gone (or unreadable) when the daemon looked.
    PeerGone,
    /// The kernel reported no peer credentials.
    PeerCredentialsUnavailable,
    /// An ancestor's entry disappeared during the walk on a host that does not
    /// hide other users' processes.
    AncestorGone,
    /// The walk did not reach the top within its bound.
    TooDeep,
    /// New panes kept starting while the walk was rechecked.
    Unsettled,
}

impl UnverifiedReason {
    /// The name the refusal log uses.
    pub fn log_name(self) -> &'static str {
        match self {
            UnverifiedReason::PeerGone => "peer-gone",
            UnverifiedReason::PeerCredentialsUnavailable => "peer-credentials-unavailable",
            UnverifiedReason::AncestorGone => "ancestor-gone",
            UnverifiedReason::TooDeep => "too-deep",
            UnverifiedReason::Unsettled => "unsettled",
        }
    }
}

/// Why the process walk cannot work on this host or platform, in the cases
/// that admit a client-endpoint caller as a person (design 2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsupportedReason {
    /// The platform has no parent lookups, or the daemon cannot read its own
    /// process entry.
    NoParentLookups,
    /// A host that hides other users' processes, and the walk stopped at an
    /// ancestor of the peer.
    HiddenAncestor,
}

/// Who is calling on one attach connection (design 2.1), decided when the
/// connection was accepted and kept for every frame on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallerClass {
    /// A person: the TUI, the desktop app, a terminal outside the deck, or a
    /// person's own plain shell pane.
    Client,
    /// A process in an agent's pane, or any caller on the agent endpoint.
    /// `pane_id` names the pane when the walk found it.
    AgentPane { pane_id: Option<String> },
    /// A client-endpoint caller the walk could not place: treated as an agent
    /// with no pane.
    Unverified { why: UnverifiedReason },
}

impl CallerClass {
    /// Whether the caller gets the agent set only.
    pub fn is_agent(&self) -> bool {
        !matches!(self, CallerClass::Client)
    }

    /// The value of `Hello`'s additive `caller_class` field (design 7.4).
    pub fn wire_name(&self) -> &'static str {
        if self.is_agent() { "agent" } else { "client" }
    }

    /// The class name the refusal log uses.
    pub fn log_name(&self) -> String {
        match self {
            CallerClass::Client => "client".to_string(),
            CallerClass::AgentPane { .. } => "agent_pane".to_string(),
            CallerClass::Unverified { why } => format!("unverified ({})", why.log_name()),
        }
    }

    /// The pane the refusal log names.
    pub fn log_pane(&self) -> &str {
        match self {
            CallerClass::AgentPane {
                pane_id: Some(pane),
            } => pane,
            _ => "unknown",
        }
    }
}

/// One accepted attach connection's endpoint and caller, fixed at accept.
#[derive(Debug, Clone)]
pub struct Connection {
    pub endpoint: EndpointClass,
    pub caller: CallerClass,
    /// PRD #2662 M3: the pane and hook capability the connection is bound
    /// to by whoever opened it, when that is not the process table: a
    /// connection an agent in a Substrate actor made, carried over its
    /// pane's agent link ([`Connection::bound_agent`]). A request on it that
    /// claims another caller is refused ([`Connection::claim_refusal`]).
    pub bound: Option<BoundCaller>,
}

/// PRD #2662 M3: the pane an attach connection carried over an agent link is
/// bound to: the pane the daemon started the link's agent in, and the hook
/// capability it started that agent with.
#[derive(Clone, PartialEq, Eq)]
pub struct BoundCaller {
    pub pane_id: String,
    pub token: Option<String>,
}

impl std::fmt::Debug for BoundCaller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoundCaller")
            .field("pane_id", &self.pane_id)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// What a bound connection ([`Connection::bound`]) answers a request that
/// claims another caller with.
pub const FOREIGN_CLAIM_REFUSED: &str =
    "refused: this connection belongs to its own agent's pane, and the request claims another";

impl Connection {
    /// An agent endpoint connection bound to `bound`: an agent's pane,
    /// whatever its process table would say, and never a person's.
    pub fn bound_agent(bound: BoundCaller) -> Self {
        Self {
            endpoint: EndpointClass::Agent,
            caller: CallerClass::AgentPane {
                pane_id: Some(bound.pane_id.clone()),
            },
            bound: Some(bound),
        }
    }

    /// Why `request` (an attach request's JSON) is refused on this
    /// connection, or `None`: on a bound connection, a `caller` claim that
    /// names another pane or presents another capability than the bound
    /// one, or one that is not a claim at all.
    pub fn claim_refusal(&self, request: &serde_json::Value) -> Option<&'static str> {
        let bound = self.bound.as_ref()?;
        let claim = match request.get("caller") {
            None | Some(serde_json::Value::Null) => return None,
            Some(serde_json::Value::Object(claim)) => claim,
            Some(_) => return Some(FOREIGN_CLAIM_REFUSED),
        };
        let pane_ok = claim.get("pane_id").and_then(|v| v.as_str()) == Some(&bound.pane_id);
        let token_ok = match (claim.get("token").and_then(|v| v.as_str()), &bound.token) {
            (Some(have), Some(want)) => crate::agent_link::keys_match(have, want),
            _ => false,
        };
        (!(pane_ok && token_ok)).then_some(FOREIGN_CLAIM_REFUSED)
    }
}

/// What an agent caller may ask (design 3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentAccess {
    /// Served exactly as for a person.
    Allowed,
    /// Served with the scoping of design section 5.
    AllowedScoped,
    /// Passed to a handler that already refuses an agent with its own words.
    OwnRefusal,
    /// Stopping the deck: the one-time confirmation's ground (design 7),
    /// decided by [`crate::agent_permissions::AgentPermissions::decide_stop`].
    Consent,
    /// Refused with [`crate::daemon_protocol::CLIENT_ONLY_REFUSED_FROM_AGENT`].
    Refused,
}

impl AgentAccess {
    /// Whether the gate lets the request through to its handler.
    pub fn reaches_handler(self) -> bool {
        matches!(
            self,
            AgentAccess::Allowed | AgentAccess::AllowedScoped | AgentAccess::OwnRefusal
        )
    }
}

/// PRD #2662 M9c: what an agent in a pane of one deck is told when it asks
/// another deck's Substrate settings for more than its sizes.
pub const OTHER_DECKS_AGENT_REFUSED: &str = "Refused: this request came from an agent in a pane of another deck, which may change only size.cpu and size.memory here. Ask the person to do the rest, from the TUI, the desktop app or their own terminal.";

/// Whether an agent in a pane of another deck may set the Substrate setting
/// `key`: the agents' sizes, which the person asks their agent to change.
pub fn other_decks_agent_may_set(key: &str) -> bool {
    matches!(key.trim(), "size.cpu" | "size.memory")
}

/// PRD #2662 M9c: the refusal of a Substrate request whose caller says it
/// runs in an agent's pane of **another** deck (`from_agent_pane`).
///
/// A deck classifies its callers by its own panes ([`CallerClass`]), so one
/// that reaches it over a deck's link, from another computer, is a client to
/// it. `dot-agent-deck substrate … --deck` therefore says when an agent runs
/// it, and the deck that is asked applies the rule. The claim can only take
/// permission away, and a caller that hides it is one this deck cannot tell
/// from the person: the rule keeps an agent from doing this by mistake, and
/// is not a boundary against one that means to. This deck's own agents are
/// refused by [`agent_access`], sizes included.
pub fn other_decks_agent_refusal(request: &AttachRequest) -> Option<&'static str> {
    let refused = match request {
        AttachRequest::SetSubstrateSetting {
            key,
            from_agent_pane,
            ..
        } => *from_agent_pane && !other_decks_agent_may_set(key),
        AttachRequest::GetSubstrateSettings { from_agent_pane }
        | AttachRequest::AllowSubstrateHost {
            from_agent_pane, ..
        }
        | AttachRequest::TestSubstrateConnection { from_agent_pane }
        | AttachRequest::RemoveDeck { from_agent_pane }
        | AttachRequest::ReviewWaitingStart {
            from_agent_pane, ..
        }
        | AttachRequest::RevokeRepositoryTrust {
            from_agent_pane, ..
        } => *from_agent_pane,
        _ => false,
    };
    refused.then_some(OTHER_DECKS_AGENT_REFUSED)
}

/// What an agent caller may ask, per request kind (design 3.1). Exhaustive
/// with no wildcard arm: a new [`AttachRequest`] variant does not compile
/// until someone classifies it here.
pub fn agent_access(request: &AttachRequest) -> AgentAccess {
    use AgentAccess::*;
    match request {
        AttachRequest::Hello { .. }
        | AttachRequest::AddressedMessage { .. }
        | AttachRequest::AgentCardCatalog
        | AttachRequest::ListInterruptedWork { .. }
        | AttachRequest::ShowInterrupted { .. }
        | AttachRequest::ReloadSchedules => Allowed,
        AttachRequest::ListAgents | AttachRequest::CloseAgents { .. } => AllowedScoped,
        AttachRequest::ReclaimInterrupted { .. }
        | AttachRequest::DismissInterrupted { .. }
        | AttachRequest::RestoreInterrupted { .. }
        | AttachRequest::StartOverInterrupted { .. }
        | AttachRequest::SendSavedTask { .. } => OwnRefusal,
        // PRD #2662 M9f: an agent may ask what a repository would start, and
        // prepare what a person already trusts; its handler refuses an
        // approval that comes from an agent, and what waits for one.
        AttachRequest::ResolveRepository { .. }
        | AttachRequest::PrepareRepositoryOrchestration { .. } => OwnRefusal,
        // Taking trust back is the person's, as giving it is.
        AttachRequest::ReviewWaitingStart { .. } | AttachRequest::RevokeRepositoryTrust { .. } => {
            Refused
        }
        AttachRequest::StopDaemon { .. } => Consent,
        AttachRequest::StartAgent { .. }
        | AttachRequest::StopAgent { .. }
        | AttachRequest::DismissRestartNotice { .. }
        | AttachRequest::ListOutcomes
        | AttachRequest::AttachStream { .. }
        | AttachRequest::Snapshot { .. }
        | AttachRequest::Resize { .. }
        | AttachRequest::SetViewerShown { .. }
        | AttachRequest::SetAgentLabel { .. }
        | AttachRequest::SubscribeEvents { .. }
        | AttachRequest::SubscribeEventsWithSnapshot { .. }
        | AttachRequest::RunNow { .. }
        | AttachRequest::DispatchWorktreeClosePreview { .. }
        | AttachRequest::ListProjects { .. }
        | AttachRequest::ResolveProject { .. }
        | AttachRequest::PrepareOrchestration { .. }
        | AttachRequest::PrepareWorkflow { .. }
        | AttachRequest::StartPreparedAgent { .. }
        | AttachRequest::FocusGained { .. }
        | AttachRequest::RecordOrchestratorContext { .. }
        | AttachRequest::ListDirectories { .. }
        | AttachRequest::NewAgentOptions { .. }
        | AttachRequest::SeedLastCommand { .. }
        | AttachRequest::ProjectTrustState { .. }
        | AttachRequest::ApproveProjectTrust { .. }
        | AttachRequest::SetProjectRoleCommands { .. }
        | AttachRequest::DenyTrustRequest { .. }
        | AttachRequest::PostMessage { .. }
        | AttachRequest::GenerateConfig { .. }
        | AttachRequest::InboxRetry { .. }
        | AttachRequest::InboxCancel { .. }
        | AttachRequest::ListInbox { .. }
        | AttachRequest::RestartDaemon { .. }
        | AttachRequest::HostMetrics
        | AttachRequest::ListAgentCards
        | AttachRequest::InvokeCardAction { .. }
        | AttachRequest::InvokeCardActionBatch { .. }
        | AttachRequest::CardCatalogEdit { .. }
        | AttachRequest::AgentOpened { .. }
        | AttachRequest::ListFleetViews
        | AttachRequest::RequestFleetView { .. }
        | AttachRequest::SendFleetViewMessage { .. }
        | AttachRequest::TypedPress { .. }
        | AttachRequest::TypedCardActionBatch { .. }
        | AttachRequest::CancelTypedPress { .. }
        | AttachRequest::TypedPressStatus { .. }
        | AttachRequest::FleetControl { .. }
        | AttachRequest::AnswerAgentPermission { .. }
        | AttachRequest::WatchAgentPermissions => Refused,
        // PRD #2662: the deck's Substrate settings and its connection check
        // are the settings screen's (desktop Settings → Substrate, the TUI's
        // `,`) and the person's `dot-agent-deck substrate` command. Setting
        // one and testing the connection change or exercise the deck's
        // access to its cluster, so they are the person's. Reading them is
        // refused too: no released workflow has an agent read them, and they
        // are a client screen's read like `HostMetrics` or
        // `ProjectTrustState`, not one of the agent set's verbs; the settings
        // hold addresses and names, not secrets, so this is the model's
        // default, not a secrecy claim. These three arms are the one check:
        // their handlers do not judge the caller again.
        // PRD #2662 M5a: allowing a host widens what agents may reach; a
        // person decides it (design MD-O3), never an agent.
        AttachRequest::GetSubstrateSettings { .. }
        | AttachRequest::SetSubstrateSetting { .. }
        | AttachRequest::AllowSubstrateHost { .. }
        | AttachRequest::TestSubstrateConnection { .. } => Refused,
        // PRD #2662 M9e: removing the deck deletes every agent's sandbox; a
        // person decides it, never an agent.
        AttachRequest::RemoveDeck { .. } => Refused,
        #[cfg(feature = "e2e")]
        AttachRequest::E2eComposerControl { .. } => Refused,
    }
}

/// The `ListAgents` reply an agent caller gets (design 5.4): a fresh
/// response that names each allowlisted field, never the person's reply with
/// fields removed, so a field added to [`AttachResponse`] or [`AgentRecord`]
/// later stays out of an agent's reply until someone adds it here. Carries no
/// live session, no screen text (no ended roles) and no other enrichment.
pub fn agent_directory(
    records: &[AgentRecord],
    orchestration_roles: Vec<crate::state::OrchestrationRoleRecord>,
) -> AttachResponse {
    let records = records.iter().map(directory_record).collect();
    AttachResponse {
        ok: true,
        agent_records: Some(records),
        orchestration_roles: Some(orchestration_roles),
        ..AttachResponse::default()
    }
}

/// One record of [`agent_directory`]. Every field is named, so a field added
/// to [`AgentRecord`] fails to compile here until it is classified.
fn directory_record(record: &AgentRecord) -> AgentRecord {
    AgentRecord {
        // Allowlisted: identity, name, folder, seat.
        id: record.id.clone(),
        pane_id_env: record.pane_id_env.clone(),
        display_name: record.display_name.clone(),
        cwd: record.cwd.clone(),
        tab_membership: record.tab_membership.clone(),
        // Everything else is left empty.
        agent_type: None,
        rows: 0,
        cols: 0,
        live: None,
        spawned_at_ms: None,
        cli_name: None,
        crashed: None,
        orchestrator_context_path: None,
        authoring_kind: None,
        inbox: None,
        input_held: None,
        input_discarded: None,
        project_config_exists: None,
        restore_warning: None,
        // PRD #2662: where the agent runs and its Substrate state is the
        // card's badge, not an address `roles`, `inbox send` or `daemon stop`
        // reads, so it is not allowlisted.
        placement: None,
    }
}

/// The agent endpoint's path for a client endpoint at `client` (design 4.3):
/// the file name with `-agent` before the extension
/// (`dot-agent-deck-attach.sock` → `dot-agent-deck-attach-agent.sock`), and
/// appended where there is none (a Windows pipe name).
///
/// PRD #1886 review (Qodo 3): on Unix, where that sibling would be longer than
/// a socket address can be while the client path itself fits, the agent
/// endpoint is a short name derived from the client path inside a per-user
/// endpoint directory of this user's own, so a client path that worked before
/// the agent endpoint existed still starts a deck. That directory is the one
/// [`crate::endpoint_resolve::prepare_owned_endpoint_dir`] makes ready: the
/// usual `<temp dir>/dot-agent-deck-<uid>`, or, when another user owns that
/// name, the relocated sibling the client endpoints use (issue #1173; PR #2733
/// review, Qodo). Which one depends on the filesystem, so the daemon resolves
/// this **once**, at startup, and carries the path to its bind, its recovery
/// (which rebinds the path startup bound) and its panes' environment
/// ([`crate::agent_pty::AgentPtyRegistry::set_attach_endpoints`]); nothing
/// derives it a second time while the daemon runs. A restarted daemon resolves
/// it again from the same client path, and the relocation's own stickiness
/// makes that the same directory; the panes it restores are handed its answer.
pub async fn resolve_agent_endpoint(client: &Path) -> std::io::Result<PathBuf> {
    #[cfg(unix)]
    {
        let primary_dir = crate::platform::paths::fallback_endpoint_dir();
        if let Some(path) = agent_endpoint_beside(client, &primary_dir) {
            return Ok(path);
        }
        let short_dir = crate::endpoint_resolve::prepare_owned_endpoint_dir().await?;
        short_agent_endpoint(client, &short_dir).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "the agent endpoint for {} cannot be placed: its sibling, and a short name \
                     in {}, are both longer than a socket address can be ({} bytes); start \
                     the daemon with a shorter attach socket path",
                    client.display(),
                    short_dir.display(),
                    crate::platform::ipc::max_endpoint_path_len()
                ),
            )
        })
    }
    #[cfg(not(unix))]
    {
        Ok(sibling_agent_endpoint(client))
    }
}

/// [`resolve_agent_endpoint`] with the directories given, so a test does not
/// depend on the process's temp directory or its owner: `primary_dir` is the
/// usual per-user directory, `short_dir` the one
/// [`crate::endpoint_resolve::prepare_owned_endpoint_dir`] chose.
#[cfg(all(unix, test))]
fn agent_endpoint_in(client: &Path, primary_dir: &Path, short_dir: &Path) -> Option<PathBuf> {
    agent_endpoint_beside(client, primary_dir).or_else(|| short_agent_endpoint(client, short_dir))
}

/// The agent endpoint when it can be named from `client` alone, without
/// choosing a per-user directory: the `-agent` sibling when it fits (or when
/// the client path does not fit either, so its own bind reports the length
/// first); and, for a client that is itself in the per-user directory or a
/// relocated sibling of it, an endpoint in that same directory:
/// [`SHORT_AGENT_ENDPOINT_FILE`] beside the default client name
/// (`attach.sock`), and [`short_agent_endpoint`]'s hashed name beside any
/// other, so two decks with explicit client names there get two agent
/// endpoints (PR #2733 review R4). `None` when the short fallback in a
/// per-user directory is needed.
#[cfg(unix)]
fn agent_endpoint_beside(client: &Path, primary_dir: &Path) -> Option<PathBuf> {
    let sibling = sibling_agent_endpoint(client);
    let limit = crate::platform::ipc::max_endpoint_path_len();
    if sibling.as_os_str().len() <= limit || client.as_os_str().len() > limit {
        return Some(sibling);
    }
    // A client in the per-user directory itself, or in a relocated sibling of
    // it (`<per-user dir>.<hex>`, issue #1173), keeps its agent endpoint
    // beside it under a name no longer than the client's own default name.
    // The per-user directory may be another user's, which is why the client
    // relocated, so the agent endpoint must not go back into it; and the
    // relocated name is longer, which is why its sibling does not fit.
    if let Some(parent) = client.parent()
        && is_deck_endpoint_dir(parent, primary_dir)
    {
        let default_name = client.file_name()
            == Some(std::ffi::OsStr::new(
                crate::platform::paths::FALLBACK_ATTACH_ENDPOINT_FILE,
            ));
        if default_name {
            let beside = parent.join(SHORT_AGENT_ENDPOINT_FILE);
            if beside.as_os_str().len() <= limit {
                return Some(beside);
            }
        }
        if let Some(hashed) = short_agent_endpoint(client, parent)
            && hashed != client
        {
            return Some(hashed);
        }
    }
    None
}

/// The short fallback in `dir`: the first 16 hex digits of the client path's
/// SHA-256, then `-agent.sock`, so two decks get two endpoints. Where that is
/// longer than a socket address can be (a relocated directory under a long
/// temp dir), as many of those digits as fit, then `.sock`, down to six
/// digits: no longer than `attach.sock`, so it fits wherever the deck's own
/// default client endpoint does. `None` when not even that fits. Two decks
/// whose short names still coincide do not share one: the second's bind
/// refuses the live listener (design 4.6).
#[cfg(unix)]
fn short_agent_endpoint(client: &Path, dir: &Path) -> Option<PathBuf> {
    use sha2::{Digest as _, Sha256};
    use std::os::unix::ffi::OsStrExt;
    let digest = Sha256::digest(client.as_os_str().as_bytes());
    let hash: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    let limit = crate::platform::ipc::max_endpoint_path_len();
    let full = dir.join(format!("{hash}-agent.sock"));
    if full.as_os_str().len() <= limit {
        return Some(full);
    }
    // The directory, its separator and `.sock`.
    let room = limit.checked_sub(dir.as_os_str().len() + 1 + ".sock".len())?;
    let digits = room.min(hash.len());
    (digits >= MIN_SHORT_AGENT_DIGITS).then(|| dir.join(format!("{}.sock", &hash[..digits])))
}

/// The fewest hash digits [`short_agent_endpoint`] names an endpoint with:
/// `<6 hex>.sock` is as long as `attach.sock`.
#[cfg(unix)]
const MIN_SHORT_AGENT_DIGITS: usize = 6;

/// The agent endpoint's file name inside the per-user endpoint directory, or a
/// relocated sibling of it, when the `-agent` sibling would not fit. Shorter
/// than the client endpoint's default name there (`attach.sock`), so it fits
/// wherever that does.
#[cfg(unix)]
const SHORT_AGENT_ENDPOINT_FILE: &str = "agent.sock";

/// Is `dir` the per-user endpoint directory `short_dir`, or one of its
/// relocated siblings (`<its name>.<suffix>` in the same parent)? Decided from
/// the names alone.
#[cfg(unix)]
fn is_deck_endpoint_dir(dir: &Path, short_dir: &Path) -> bool {
    if dir == short_dir {
        return true;
    }
    let (Some(name), Some(primary)) = (
        dir.file_name().and_then(|n| n.to_str()),
        short_dir.file_name().and_then(|n| n.to_str()),
    ) else {
        return false;
    };
    dir.parent() == short_dir.parent()
        && name
            .strip_prefix(primary)
            .and_then(|rest| rest.strip_prefix('.'))
            .is_some_and(|suffix| !suffix.is_empty())
}

/// The `-agent` sibling of `client`'s file name.
fn sibling_agent_endpoint(client: &Path) -> PathBuf {
    let stem = client
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = match client.extension() {
        Some(extension) => format!("{stem}-agent.{}", extension.to_string_lossy()),
        None => format!("{stem}-agent"),
    };
    client.with_file_name(name)
}

/// Why a daemon's endpoints cannot be bound together, before anything is
/// unlinked (design 4.6): its derived agent path equals its own client path
/// or its hook path. The message names the path and says "address already in
/// use", the kind a live collision fails with too.
///
/// `agent` is the path [`resolve_agent_endpoint`] resolved for `client`.
pub fn self_collision(hook: &Path, client: &Path, agent: &Path) -> Option<std::io::Error> {
    let clash = if agent == client {
        Some("its own client endpoint")
    } else if agent == hook {
        Some("its own hook socket")
    } else if client == hook {
        Some("its own hook socket (the client endpoint)")
    } else {
        None
    }?;
    Some(std::io::Error::new(
        std::io::ErrorKind::AddrInUse,
        format!(
            "address already in use (AddrInUse): the agent endpoint {} would be {clash}; \
             start the daemon with another attach socket path",
            agent.display()
        ),
    ))
}

/// A stored answer the `Hello` reply reports to a client (design 7.4). The
/// field it rides in is absent while unanswered, which reads as "not
/// allowed".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPermission {
    pub key: PermissionKey,
    pub allowed: bool,
}

/// The behaviours the one-time confirmation can gate (design 7.1). Closed:
/// an unknown spelling fails to parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionKey {
    /// An agent stopping the deck it runs in.
    StopDeck,
}

impl PermissionKey {
    /// The key's spelling on the wire and in the answers file.
    pub fn as_str(self) -> &'static str {
        match self {
            PermissionKey::StopDeck => "stop-deck",
        }
    }
}

/// The answer to an `AnswerAgentPermission` from a client whose request id
/// names no open question (answered in another client, a stale replay, or a
/// question a restarted daemon no longer holds).
pub const NO_OPEN_PERMISSION_QUESTION: &str =
    "That question is no longer open, so nothing was changed.";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// PRD #2662 M3: a connection bound to an agent's pane is that pane's
    /// agent, and a request claiming any other caller is refused: another
    /// pane, another capability, a claim with no capability, or a value that
    /// is not a claim. A request with no claim, or the pane's own, passes.
    #[test]
    fn a_bound_connection_refuses_any_other_callers_claim() {
        let conn = Connection::bound_agent(BoundCaller {
            pane_id: "p".into(),
            token: Some("t".into()),
        });
        assert_eq!(
            conn.caller,
            CallerClass::AgentPane {
                pane_id: Some("p".into())
            }
        );
        assert!(conn.caller.is_agent());
        let claim = |caller: serde_json::Value| {
            conn.claim_refusal(&serde_json::json!({"op": "addressed-message", "caller": caller}))
        };
        assert_eq!(
            conn.claim_refusal(&serde_json::json!({"op": "hello"})),
            None
        );
        assert_eq!(claim(serde_json::Value::Null), None);
        assert_eq!(
            claim(serde_json::json!({"pane_id": "p", "token": "t"})),
            None
        );
        for foreign in [
            serde_json::json!({"pane_id": "q", "token": "t"}),
            serde_json::json!({"pane_id": "p", "token": "u"}),
            serde_json::json!({"pane_id": "p"}),
            serde_json::json!("p"),
        ] {
            assert_eq!(
                claim(foreign.clone()),
                Some(FOREIGN_CLAIM_REFUSED),
                "{foreign}"
            );
        }
        let unbound = Connection {
            bound: None,
            ..conn.clone()
        };
        assert_eq!(
            unbound.claim_refusal(&serde_json::json!({"caller": {"pane_id": "q"}})),
            None
        );
    }

    fn full_record() -> AgentRecord {
        serde_json::from_value(json!({
            "id": "7",
            "pane_id_env": "pane-7",
            "display_name": "worker",
            "cwd": "/work",
            "tab_membership": {"kind":"orchestration","name":"team","role_index":1,
                "role_name":"worker","is_start_role":false,"orchestration_cwd":"/work",
                "display_title":"Team","orchestration_id":"team-1"},
            "agent_type": "claude_code",
            "rows": 40,
            "cols": 120,
            "spawned_at_ms": 5,
            "cli_name": "claude",
            "crashed": true,
            "orchestrator_context_path": "/ctx",
            "authoring_kind": "dispatcher",
            "project_config_exists": true,
            "restore_warning": "careful",
            "placement": {"atespace":"deck-space-7",
                "actor":"actor-seven","link":"connected"},
        }))
        .unwrap()
    }

    /// The JSON of the projection carries exactly the allowlisted keys, so a
    /// field added to either struct later fails here until it is classified.
    #[test]
    fn the_agent_directory_carries_exactly_the_allowlisted_keys() {
        let role = crate::state::OrchestrationRoleRecord {
            pane_id: "pane-0".into(),
            role: "orchestrator".into(),
            orchestration: "team".into(),
            is_orchestrator: true,
        };
        let full = full_record();
        assert!(full.placement.is_some(), "the input carries a placement");
        let reply = serde_json::to_value(agent_directory(&[full], vec![role])).unwrap();
        let keys: Vec<&str> = reply
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let mut keys = keys;
        keys.sort_unstable();
        assert_eq!(keys, ["agent_records", "ok", "orchestration_roles"]);
        let record = &reply["agent_records"][0];
        let mut record_keys: Vec<&str> = record
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        record_keys.sort_unstable();
        assert_eq!(
            record_keys,
            ["cwd", "display_name", "id", "pane_id_env", "tab_membership"]
        );
        assert_eq!(record["tab_membership"]["orchestration_id"], "team-1");
        let role = &reply["orchestration_roles"][0];
        let mut role_keys: Vec<&str> = role
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        role_keys.sort_unstable();
        assert_eq!(
            role_keys,
            ["is_orchestrator", "orchestration", "pane_id", "role"]
        );
        // Not one byte of the excluded values survives.
        let text = reply.to_string();
        for excluded in [
            "claude",
            "/ctx",
            "careful",
            "dispatcher",
            "substrate",
            "deck-space-7",
            "actor-seven",
        ] {
            assert!(!text.contains(excluded), "{excluded} leaked: {text}");
        }
    }

    fn request(value: Value) -> AttachRequest {
        serde_json::from_value(value).unwrap()
    }

    /// A few dangerous kinds and the whole agent set, pinned. The exhaustive
    /// match keeps every other kind classified at compile time.
    #[test]
    fn agent_access_pins_the_dangerous_kinds_and_the_agent_set() {
        for refused in [
            json!({"op":"stop-agent","id":"1"}),
            json!({"op":"attach-stream","id":"1"}),
            json!({"op":"snapshot","id":"1"}),
            json!({"op":"list-inbox","bodies":true}),
            json!({"op":"run-now","name":"x"}),
            json!({"op":"restart-daemon","expected_version":"x"}),
            json!({"op":"dismiss-restart-notice","instance":"p"}),
            json!({"op":"start-agent","command":"sh","cwd":"/"}),
            json!({"op":"answer-agent-permission","request_id":"r","key":"stop-deck","allow":true}),
            // PRD #2662 M5a (review R11-7): an agent never widens a network.
            json!({"op":"allow-substrate-host","id":"1","host":"pypi.org","scope":"agent"}),
            json!({"op":"allow-substrate-host","host":"pypi.org","scope":"deck"}),
            // PRD #2662 M9e: an agent never removes the deck it runs in.
            json!({"op":"remove-deck"}),
            json!({"op":"remove-deck","from_agent_pane":false}),
            // PRD #2662 M9f: nor takes back what a person approved.
            json!({"op":"revoke-repository-trust","url":"https://github.com/acme/widgets"}),
        ] {
            assert_eq!(
                agent_access(&request(refused.clone())),
                AgentAccess::Refused,
                "{refused}"
            );
        }
        assert_eq!(
            agent_access(&request(json!({"op":"stop-daemon","force":true}))),
            AgentAccess::Consent
        );
        assert!(!AgentAccess::Consent.reaches_handler());
        for allowed in [
            json!({"op":"hello","client_version":1}),
            json!({"op":"reload-schedules"}),
            json!({"op":"agent-card-catalog"}),
        ] {
            assert_eq!(agent_access(&request(allowed)), AgentAccess::Allowed);
        }
        assert_eq!(
            agent_access(&request(json!({"op":"list-agents"}))),
            AgentAccess::AllowedScoped
        );
    }

    /// PRD #2662 under PRD #1886: the deck's Substrate settings and its
    /// connection check are client-only, the read included, so the gate is
    /// the one check and their handlers never see an agent caller.
    #[test]
    fn the_substrate_verbs_are_client_only() {
        for op in [
            json!({"op":"get-substrate-settings"}),
            json!({"op":"set-substrate-setting","key":"image","value":"img:agent"}),
            json!({"op":"test-substrate-connection"}),
        ] {
            let access = agent_access(&request(op.clone()));
            assert_eq!(access, AgentAccess::Refused, "{op}");
            assert!(!access.reaches_handler(), "{op}");
        }
    }

    /// PRD #2662 M9c: a caller that says it is an agent of another deck may
    /// change the two sizes and nothing else; one that says nothing is not
    /// judged by this rule, and a deck's own agent is refused sizes too.
    #[test]
    fn another_decks_agent_may_set_sizes_only() {
        let claimed = |mut op: serde_json::Value| {
            op["from_agent_pane"] = json!(true);
            other_decks_agent_refusal(&request(op))
        };
        for key in ["size.cpu", "size.memory"] {
            let op = json!({"op":"set-substrate-setting","key":key,"value":"2"});
            assert_eq!(claimed(op.clone()), None, "{key}");
            assert_eq!(agent_access(&request(op)), AgentAccess::Refused);
        }
        for op in [
            json!({"op":"set-substrate-setting","key":"network.allow","value":"pypi.org"}),
            json!({"op":"set-substrate-setting","key":"size","value":"2"}),
            json!({"op":"set-substrate-setting","key":"size.cpu.x","value":"2"}),
            json!({"op":"get-substrate-settings"}),
            json!({"op":"test-substrate-connection"}),
            json!({"op":"allow-substrate-host","host":"pypi.org","scope":"deck"}),
            // PRD #2662 M9e: another deck's agent never removes this one.
            json!({"op":"remove-deck"}),
            // PRD #2662 M9f: nor takes back what a person approved in it.
            json!({"op":"revoke-repository-trust","url":"https://github.com/acme/widgets"}),
        ] {
            assert_eq!(claimed(op.clone()), Some(OTHER_DECKS_AGENT_REFUSED), "{op}");
            assert_eq!(
                other_decks_agent_refusal(&request(op.clone())),
                None,
                "{op}"
            );
            let sent = serde_json::to_value(request(op.clone())).unwrap();
            assert_eq!(sent, op, "a request that claims nothing is as it was");
        }
    }

    #[test]
    fn an_unknown_permission_key_fails_to_parse() {
        let error = serde_json::from_value::<AttachRequest>(
            json!({"op":"answer-agent-permission","request_id":"r","key":"stop-everything","allow":true}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("stop-everything"), "{error}");
    }

    #[tokio::test]
    async fn the_agent_endpoint_is_the_client_name_with_agent_before_the_extension() {
        assert_eq!(
            resolve_agent_endpoint(Path::new("/run/user/1000/dot-agent-deck-attach.sock"))
                .await
                .unwrap(),
            Path::new("/run/user/1000/dot-agent-deck-attach-agent.sock")
        );
        assert_eq!(
            resolve_agent_endpoint(Path::new("/tmp/client"))
                .await
                .unwrap(),
            Path::new("/tmp/client-agent")
        );
    }

    /// PRD #1886 review (Qodo 3): a client path that fits the platform's
    /// socket-address limit but whose `-agent` sibling would not gets a short,
    /// deterministic agent endpoint in the per-user directory instead, so a
    /// deck that started before the agent endpoint existed still starts. A
    /// sibling that fits is unchanged.
    #[cfg(unix)]
    #[test]
    fn an_agent_endpoint_that_would_not_fit_falls_back_to_a_short_per_user_path() {
        let primary_dir = Path::new("/run/user/1000/dot-agent-deck");
        let short_dir = primary_dir;
        let limit = crate::platform::ipc::max_endpoint_path_len();
        let fits = |path: &Path| path.as_os_str().len() <= limit;
        // A client path exactly at the limit: valid itself, its sibling 6 bytes over.
        let dir = format!("/{}", "d".repeat(40));
        let name_len = limit - dir.len() - 1 - ".sock".len();
        let client = PathBuf::from(format!("{dir}/{}.sock", "c".repeat(name_len)));
        assert_eq!(client.as_os_str().len(), limit);
        let agent = agent_endpoint_in(&client, primary_dir, short_dir).unwrap();
        assert_eq!(agent.parent(), Some(short_dir), "{}", agent.display());
        assert!(fits(&agent), "{}", agent.display());
        assert!(
            agent
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .ends_with("-agent.sock")
        );
        assert_eq!(
            agent,
            agent_endpoint_in(&client, primary_dir, short_dir).unwrap(),
            "deterministic"
        );
        let other = PathBuf::from(format!("{dir}/{}.sock", "e".repeat(name_len)));
        assert_ne!(
            agent_endpoint_in(&other, primary_dir, short_dir).unwrap(),
            agent,
            "two clients get two endpoints"
        );
        // A sibling that fits is the sibling, wherever the per-user directory is.
        let near = PathBuf::from(format!("{dir}/{}.sock", "c".repeat(name_len - 6)));
        let sibling = agent_endpoint_in(&near, primary_dir, short_dir).unwrap();
        assert!(fits(&sibling));
        assert_eq!(sibling.parent(), near.parent());
        assert_eq!(
            sibling,
            near.with_file_name(format!("{}-agent.sock", "c".repeat(name_len - 6)))
        );
        assert_eq!(
            agent_endpoint_beside(&near, primary_dir),
            Some(sibling),
            "a sibling that fits needs no per-user directory chosen"
        );
        assert_eq!(agent_endpoint_beside(&client, primary_dir), None);
    }

    /// PR #2733 review (Qodo): when another user owns the usual per-user
    /// directory, the short fallback goes into the directory the deck chose
    /// instead (its relocated sibling), never into the taken one.
    #[cfg(unix)]
    #[test]
    fn the_short_agent_endpoint_goes_into_the_directory_chosen_for_it() {
        let primary_dir = Path::new("/tmp/dot-agent-deck-1000");
        let relocated = Path::new("/tmp/dot-agent-deck-1000.0123456789abcdef");
        let limit = crate::platform::ipc::max_endpoint_path_len();
        let dir = format!("/{}", "d".repeat(40));
        let name_len = limit - dir.len() - 1 - ".sock".len();
        let client = PathBuf::from(format!("{dir}/{}.sock", "c".repeat(name_len)));
        let agent = agent_endpoint_in(&client, primary_dir, relocated).unwrap();
        assert_eq!(agent.parent(), Some(relocated), "{}", agent.display());
        assert_eq!(
            agent.file_name(),
            agent_endpoint_in(&client, primary_dir, primary_dir)
                .unwrap()
                .file_name(),
            "the same name, whichever directory holds it"
        );

        // A relocated directory under a long temp dir: the name shrinks to
        // the digits that fit, never below the length of `attach.sock`.
        let long = PathBuf::from(format!("/{}", "t".repeat(limit - 1 - 1 - 13)));
        assert_eq!(long.as_os_str().len() + 1 + 13, limit);
        let shrunk = short_agent_endpoint(&client, &long).expect("eight digits fit");
        let name = shrunk.file_name().unwrap().to_str().unwrap();
        assert_eq!(name.len(), 13, "{name}");
        assert!(
            agent
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(&name[..8])
        );
        assert!(name.ends_with(".sock"));
        assert_eq!(shrunk.as_os_str().len(), limit);
        let at_minimum = PathBuf::from(format!(
            "/{}",
            "t".repeat(limit - 1 - 1 - "attach.sock".len())
        ));
        assert_eq!(
            short_agent_endpoint(&client, &at_minimum).map(|path| path.file_name().unwrap().len()),
            Some("attach.sock".len()),
            "fits wherever attach.sock does"
        );
        let too_long = PathBuf::from(format!("/{}", "t".repeat(limit - 1 - "attach.sock".len())));
        assert_eq!(short_agent_endpoint(&client, &too_long), None);
    }

    /// A client in a relocated per-user directory (issue #1173: another user
    /// owns `dot-agent-deck-<uid>`) whose `-agent` sibling would not fit keeps
    /// its agent endpoint beside it, never in the per-user directory another
    /// user owns (the `socket_014` red on PR #2733). The same holds for the
    /// per-user directory itself.
    #[cfg(unix)]
    #[test]
    fn a_relocated_client_keeps_its_agent_endpoint_out_of_the_taken_per_user_directory() {
        let limit = crate::platform::ipc::max_endpoint_path_len();
        // A temp dir long enough that `<dir>.<16 hex>/attach.sock` fits and
        // `<dir>.<16 hex>/attach-agent.sock` does not.
        let base_len = limit - ".0123456789abcdef/attach.sock".len() - "/dot-agent-deck-1000".len();
        let base = format!("/{}", "t".repeat(base_len - 1));
        let short_dir = PathBuf::from(format!("{base}/dot-agent-deck-1000"));
        let relocated = PathBuf::from(format!("{base}/dot-agent-deck-1000.0123456789abcdef"));
        let client = relocated.join("attach.sock");
        assert_eq!(client.as_os_str().len(), limit);
        assert!(sibling_agent_endpoint(&client).as_os_str().len() > limit);
        let agent = agent_endpoint_in(&client, &short_dir, &short_dir).unwrap();
        assert_eq!(agent, relocated.join("agent.sock"), "{}", agent.display());
        assert!(agent.as_os_str().len() <= limit);
        assert_ne!(agent.parent(), Some(short_dir.as_path()));

        // The per-user directory itself, at the same length.
        let long_primary = PathBuf::from(format!("{base}/dot-agent-deck-1000.0123456789abcde"));
        let in_primary = long_primary.join("attach.sock");
        assert_eq!(
            agent_endpoint_in(&in_primary, &long_primary, &long_primary),
            Some(long_primary.join("agent.sock"))
        );

        // PR #2733 review R4: only the default client name gets `agent.sock`.
        // Two decks with long explicit client names in one deck endpoint
        // directory get two distinct agent endpoints, both in that directory.
        let explicit_room = limit - relocated.as_os_str().len() - 1 - ".sock".len();
        let first = relocated.join(format!("{}.sock", "a".repeat(explicit_room)));
        let second = relocated.join(format!("{}.sock", "b".repeat(explicit_room)));
        assert_eq!(first.as_os_str().len(), limit);
        let first_agent = agent_endpoint_in(&first, &short_dir, &short_dir).unwrap();
        let second_agent = agent_endpoint_in(&second, &short_dir, &short_dir).unwrap();
        assert_ne!(first_agent, second_agent, "two decks, two agent endpoints");
        for (client, agent) in [(&first, &first_agent), (&second, &second_agent)] {
            assert_eq!(
                agent.parent(),
                Some(relocated.as_path()),
                "{}",
                agent.display()
            );
            assert_ne!(agent, &relocated.join("agent.sock"), "{}", agent.display());
            assert_ne!(agent, client);
            assert!(agent.as_os_str().len() <= limit, "{}", agent.display());
        }
        assert_ne!(
            first_agent, agent,
            "an explicit name never takes the default deck's agent.sock"
        );

        // Names that only resemble a relocated sibling do not count: another
        // uid's per-user directory, or a different parent.
        let other_uid = PathBuf::from(format!("{base}/dot-agent-deck-10000123456789abcdef"));
        assert!(!is_deck_endpoint_dir(&other_uid, &short_dir));
        assert!(!is_deck_endpoint_dir(
            Path::new("/elsewhere/dot-agent-deck-1000.0123456789abcdef"),
            &short_dir
        ));
        assert!(!is_deck_endpoint_dir(
            &PathBuf::from(format!("{base}/dot-agent-deck-1000.")),
            &short_dir
        ));
    }

    #[test]
    fn a_daemon_whose_agent_path_is_its_hook_or_client_path_refuses() {
        let error = self_collision(
            Path::new("/s/self-agent.sock"),
            Path::new("/s/self.sock"),
            Path::new("/s/self-agent.sock"),
        )
        .expect("the hook socket is the derived agent path");
        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
        assert!(error.to_string().contains("/s/self-agent.sock"), "{error}");
        assert!(
            self_collision(
                Path::new("/s/hook.sock"),
                Path::new("/s/attach.sock"),
                Path::new("/s/attach-agent.sock"),
            )
            .is_none()
        );
        assert!(
            self_collision(
                Path::new("/s/a.sock"),
                Path::new("/s/a.sock"),
                Path::new("/s/a-agent.sock"),
            )
            .is_some()
        );
        assert!(
            self_collision(
                Path::new("/s/hook.sock"),
                Path::new("/s/attach.sock"),
                Path::new("/s/attach.sock"),
            )
            .is_some(),
            "an agent path equal to the client path"
        );
    }

    #[test]
    fn a_client_start_is_a_person_shell_only_without_agent_seat_or_authoring() {
        let seat = TabMembership::Orchestration {
            name: "t".into(),
            role_index: 0,
            role_name: "o".into(),
            is_start_role: true,
            orchestration_cwd: None,
            display_title: None,
            orchestration_id: None,
        };
        assert_eq!(
            PaneKind::for_client_start(None, None, None, false),
            PaneKind::PersonShell
        );
        assert_eq!(
            PaneKind::for_client_start(Some(&AgentType::None), None, None, false),
            PaneKind::PersonShell
        );
        assert_eq!(
            PaneKind::for_client_start(Some(&AgentType::ClaudeCode), None, None, false),
            PaneKind::Agent
        );
        assert_eq!(
            PaneKind::for_client_start(None, None, Some(&seat), false),
            PaneKind::Agent
        );
        assert_eq!(
            PaneKind::for_client_start(None, None, None, true),
            PaneKind::Agent
        );
    }

    /// R5: a client start that names its agent only by command is an agent's
    /// pane, as the spawn resolves it; a plain shell command stays the
    /// person's.
    #[test]
    fn a_client_start_naming_an_agent_by_command_is_an_agent_pane() {
        assert_eq!(
            PaneKind::for_client_start(None, Some("claude"), None, false),
            PaneKind::Agent
        );
        assert_eq!(
            PaneKind::for_client_start(None, Some("sh -c 'codex --yolo'"), None, false),
            PaneKind::Agent
        );
        // An explicit "no agent" type does not hide a command that is one.
        assert_eq!(
            PaneKind::for_client_start(Some(&AgentType::None), Some("claude"), None, false),
            PaneKind::Agent
        );
        assert_eq!(
            PaneKind::for_client_start(None, Some("bash"), None, false),
            PaneKind::PersonShell
        );
        assert_eq!(
            PaneKind::migrate(None, Some("opencode"), None, false),
            PaneKind::Agent
        );
    }

    /// Kindless records (an older daemon's) are agents unless every frozen
    /// field says a person's shell; a stored kind round-trips.
    #[test]
    fn a_kindless_record_migrates_from_its_frozen_fields() {
        assert_eq!(
            PaneKind::migrate(None, None, None, false),
            PaneKind::PersonShell
        );
        assert_eq!(PaneKind::migrate(None, None, None, true), PaneKind::Agent);
        assert_eq!(
            PaneKind::migrate(Some(&AgentType::Codex), None, None, false),
            PaneKind::Agent
        );
        assert_eq!(
            serde_json::to_value(PaneKind::PersonShell).unwrap(),
            json!("person-shell")
        );
        assert_eq!(
            serde_json::from_value::<PaneKind>(json!("agent")).unwrap(),
            PaneKind::Agent
        );
    }

    #[test]
    fn the_caller_class_reports_agent_for_every_restricted_caller() {
        assert_eq!(CallerClass::Client.wire_name(), "client");
        assert_eq!(
            CallerClass::AgentPane { pane_id: None }.wire_name(),
            "agent"
        );
        assert_eq!(
            CallerClass::Unverified {
                why: UnverifiedReason::PeerGone
            }
            .wire_name(),
            "agent"
        );
    }

    /// PRD #1886 (design 4.6): a live listener at the path is not replaced by
    /// a bind under the same lock; a stale inode is.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_exclusive_bind_keeps_a_live_listener_and_replaces_a_stale_one() {
        use std::os::unix::fs::MetadataExt;
        let root = crate::test_temp::tempdir().unwrap();
        let path = root.path().join("attach.sock");
        let live = crate::daemon_protocol::bind_endpoint_exclusive(&path).unwrap();
        let before = std::fs::metadata(&path).unwrap().ino();
        let err = crate::daemon_protocol::bind_endpoint_exclusive(&path)
            .err()
            .expect("a live listener is not replaced");
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
        assert!(err.to_string().contains(path.to_str().unwrap()), "{err}");
        assert_eq!(std::fs::metadata(&path).unwrap().ino(), before);
        // Closed, the inode is stale: the next bind takes the path and
        // accepts there (the filesystem may hand the new inode the old number).
        drop(live);
        let _rebound = crate::daemon_protocol::bind_endpoint_exclusive(&path).unwrap();
        assert!(std::os::unix::net::UnixStream::connect(&path).is_ok());
    }

    /// PRD #1886 review (Qodo 2): a refused connect does not prove the entry
    /// at the path is a stale socket. A regular file, a directory and a
    /// symlink (even one pointing at a stale socket) are refused with an
    /// error naming the path, and each is left exactly as it was.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_exclusive_bind_refuses_an_entry_that_is_not_a_socket() {
        use std::os::unix::fs::MetadataExt;
        let root = crate::test_temp::tempdir().unwrap();
        let file = root.path().join("file.sock");
        std::fs::write(&file, b"keep me").unwrap();
        let dir = root.path().join("dir.sock");
        std::fs::create_dir(&dir).unwrap();
        let stale = root.path().join("stale.sock");
        drop(std::os::unix::net::UnixListener::bind(&stale).unwrap());
        let link = root.path().join("link.sock");
        std::os::unix::fs::symlink(&stale, &link).unwrap();
        for (path, kind) in [
            (&file, "a regular file"),
            (&dir, "a directory"),
            (&link, "a symlink"),
        ] {
            let before = std::fs::symlink_metadata(path).unwrap();
            let err = crate::daemon_protocol::bind_endpoint_exclusive(path)
                .err()
                .unwrap_or_else(|| panic!("{kind} at the endpoint must not be replaced"));
            assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists, "{err}");
            let message = err.to_string();
            assert!(message.contains(path.to_str().unwrap()), "{message}");
            assert!(message.contains("not a socket"), "{message}");
            assert!(message.contains(kind), "{message}");
            let after = std::fs::symlink_metadata(path).expect("the entry survives");
            assert_eq!((after.dev(), after.ino()), (before.dev(), before.ino()));
            assert_eq!(after.file_type(), before.file_type());
        }
        assert_eq!(std::fs::read(&file).unwrap(), b"keep me");
        assert!(stale.exists(), "the symlink's target is untouched too");
    }

    /// PRD #1886 review (Qodo 2): the unlink removes only the inode the probe
    /// found stale. Another socket renamed over the path between the probe
    /// and the unlink is left in place, and the bind refuses.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_exclusive_bind_unlinks_only_the_inode_it_probed() {
        use std::os::unix::fs::MetadataExt;
        let root = crate::test_temp::tempdir().unwrap();
        let path = root.path().join("attach.sock");
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        let other = root.path().join("other.sock");
        let successor = std::os::unix::net::UnixListener::bind(&other).unwrap();
        let successor_inode = std::fs::metadata(&other).unwrap().ino();
        let err = crate::daemon_protocol::bind_endpoint_exclusive_after_probe(&path, || {
            std::fs::rename(&other, &path).unwrap();
        })
        .err()
        .expect("a path that changed after its probe is not unlinked");
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse, "{err}");
        assert!(err.to_string().contains(path.to_str().unwrap()), "{err}");
        assert_eq!(std::fs::metadata(&path).unwrap().ino(), successor_inode);
        assert!(std::os::unix::net::UnixStream::connect(&path).is_ok());
        drop(successor);
    }

    /// PRD #1886 auditor P2: the exclusive bind's probe of a listener that
    /// never accepts and whose accept queue is full comes back within its
    /// bound instead of parking in `connect(2)`. Where the platform parks such
    /// a connect (Linux), the probe proves nothing stale, so the bind refuses
    /// with `AddrInUse` and leaves the inode where it is. The BSDs refuse the
    /// connect outright, which reads as stale there (the documented limit);
    /// only the bound is asserted for them.
    #[cfg(unix)]
    #[test]
    fn the_exclusive_bind_probe_is_bounded_and_refuses_a_listener_that_never_accepts() {
        use crate::platform::ipc::{QueueFull, SaturatedListener};
        use std::os::unix::fs::MetadataExt;
        use std::time::{Duration, Instant};
        let saturated = SaturatedListener::new();
        let path = saturated.path.clone();
        let before = std::fs::metadata(&path).unwrap().ino();
        // On its own thread, so a probe that parks fails the test rather than
        // hanging it. The thread enters a runtime, as production's blocking-pool
        // callers ([`crate::daemon_protocol::bind_endpoint_locked`], the
        // supervision's rebind) do: where the probe reads the listener as stale
        // (the BSDs, macOS included), the bind goes on to tokio's
        // `UnixListener::bind`, which needs a reactor.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn({
            let path = path.clone();
            move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("build a runtime for the bind");
                let _entered = runtime.enter();
                let started = Instant::now();
                let bound = crate::daemon_protocol::bind_endpoint_exclusive(&path);
                // Dropped here, inside the runtime, so a listener the BSDs
                // bound is deregistered while its reactor still runs.
                let _ = tx.send((started.elapsed(), bound.map(drop)));
            }
        });
        let (elapsed, bound) = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the probe never returned: it is parked in connect(2)");
        // A generous multiple: the assertion is "bounded, not parked", and a
        // loaded box may schedule the thread late.
        assert!(
            elapsed < crate::daemon_protocol::ENDPOINT_PROBE_TIMEOUT * 8,
            "the probe must end within its bound, took {elapsed:?}"
        );
        if saturated.behaviour == QueueFull::Parks {
            let err = bound.expect_err("a listener that may be live is not replaced");
            assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse, "{err}");
            assert!(err.to_string().contains("could not prove"), "{err}");
            assert!(err.to_string().contains(path.to_str().unwrap()), "{err}");
            assert_eq!(
                std::fs::metadata(&path).unwrap().ino(),
                before,
                "nothing was unlinked"
            );
        }
    }
}
