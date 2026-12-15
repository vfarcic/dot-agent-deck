use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use dot_agent_deck::agent_pty::{
    AgentRecord, TabMembership, clamp_pty_dims, is_valid_cwd, is_valid_display_name,
    is_valid_orchestration_cwd, is_valid_pane_id_env,
};
use dot_agent_deck::authoring_seeds::AuthoringKind;
use dot_agent_deck::daemon_client::{Endpoint, Incarnation};
use dot_agent_deck::daemon_protocol::PROTOCOL_VERSION;
use dot_agent_deck::event::{AgentType, ProjectOrchestration, ResolvedProject, Writable};
use dot_agent_deck::state::SessionStatus;
use serde::{Deserialize, Serialize};
use tauri::ipc::JavaScriptChannelId;

pub(crate) const TERMINAL_INPUT_MAX_BYTES: usize = 64 * 1024;
pub(crate) const COMMAND_MAX_BYTES: usize = 64 * 1024;
const AGENT_ID_MAX_BYTES: usize = 256;
const ERROR_MESSAGE_MAX_CHARS: usize = 2048;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopSnapshot {
    pub connection: DesktopConnection,
    pub agents: Vec<DesktopAgent>,
    // PRD #819 M6: no `project_cwd`. It was `desktop_project_cwd()` — a
    // compile-time `CARGO_MANIFEST_DIR` guess falling back to the desktop
    // process's own `current_dir()` — and it answered a question this client is
    // no longer allowed to ask itself. Against a remote daemon it named a path
    // on the WRONG filesystem and nothing said so. The project a launch runs in
    // now comes from `list-projects` / `resolve-project`; the directory the
    // header shows comes from the daemon-reported agent `cwd` it already
    // preferred.
    /// Issue #887: the daemon's registered-schedule revision, copied through
    /// from the `ListAgents` reply
    /// ([`dot_agent_deck::daemon_protocol::AttachResponse::schedule_revision`]).
    ///
    /// It is a **change notice and nothing else** — no schedule reaches this
    /// snapshot, and none should: the webview shows no schedule surface. What it
    /// buys is the one seed of the daemon's project list the webview could not
    /// observe. `projectsRevision` in `App.tsx` already carries the connection
    /// status, the agent count and the agent/orchestration cwds; appending this
    /// closes the last seed that could move without the picker being able to
    /// notice, which is why a schedule registered while the app is open did not
    /// make the **Projects** picker re-list.
    ///
    /// Absent from a daemon that does not report one, in which case the picker
    /// behaves exactly as it did before — the manual **Refresh** button was
    /// always the remedy and remains one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schedule_revision: Option<u64>,
    pub protocol_version: u32,
    pub source: &'static str,
    /// Every deck the app is observing, by [`DesktopConnection::deck_id`], in
    /// observed order with the SELECTED deck first (PRD #742 M5).
    ///
    /// # Why membership is on the wire rather than inferred
    ///
    /// M4 asked the same question of the frontend and found there is no signal
    /// to infer it from: a deck LEAVING the observed set produces no event at
    /// all. `apply_selection` ends the departed deck's watcher, and under
    /// `All` -> `local` the resolved deck does not move, so it emits nothing
    /// either. A webview that only upserts what arrives would keep that deck's
    /// agents on screen, frozen and looking live. M4 approximated it by
    /// resetting membership at `connect()`; this is the exact version, and it
    /// costs one `Vec<String>` on a snapshot that already carries an agent list.
    ///
    /// # Two invariants, both relied on by the webview
    ///
    /// **Selected first**, so `fleet[0]` answers "which deck are the
    /// single-deck surfaces bound to" — a question nothing on the stream could
    /// answer before, because under `All` every observed deck emits the same
    /// shape and the frontend had to re-learn it at `connect()`.
    ///
    /// **Never empty.** A deck the app cannot reach is still an entry here and
    /// still emits its own `disconnected` snapshot, because "no agents" and "we
    /// cannot see the agents" are different statements and an absent entry
    /// cannot tell them apart.
    ///
    /// Every deck's snapshot carries the same list — it is a property of the
    /// applied document, not of the deck that happened to emit — so a webview
    /// may prune on any arrival.
    pub fleet: Vec<String>,
    /// The members of [`Self::fleet`] the app cannot connect to, with what they
    /// need to be rendered (PRD #742 M12).
    ///
    /// A configured deck with no socket path yet has no watcher, so it never
    /// emits a snapshot of its own — and the webview deliberately does not
    /// invent an entry for an id in `fleet` it has heard nothing about, because
    /// for a real deck that would be a connection state nobody measured. This
    /// is the crate saying what it knows without measuring: the row exists, it
    /// has no address, and here is what to call it. The webview builds the
    /// group from these three fields rather than guessing at any of them.
    ///
    /// Carried on every snapshot for the same reason `fleet` is — it is a
    /// property of the applied document and not of the deck that emitted — so
    /// any arrival re-states the whole list and a webview may rebuild from it.
    pub unconfigured: Vec<UnconfiguredDeckDto>,
    /// The members of [`Self::fleet`] the app CONNECTS to, each NAMED (PRD
    /// #742 M14).
    ///
    /// # Why an id is not enough
    ///
    /// A deck joins [`Self::fleet`] the moment the document is applied and
    /// emits its own snapshot only once its watcher has established — a tunnel,
    /// a handshake and a `ListAgents` later. Between the two the webview knows
    /// the deck exists and knows nothing else about it, so it renders a group
    /// that has not reported yet rather than letting the fleet's own total
    /// climb under the reader.
    ///
    /// It cannot name that group from `fleet` alone. [`deck_wire_id`] mints
    /// `deck-<16 hex>` from a hash of the endpoint's identity, which is exactly
    /// what makes it a safe key and exactly what makes it unreadable — and the
    /// webview has no id-to-row join to reach for, because a stored row's
    /// [`crate::settings::EndpointId`] is a different value entirely. Without
    /// this list `deckName` would fall through to "Local deck" for a remote
    /// deck it has never heard from.
    ///
    /// So this is the same statement [`Self::unconfigured`] makes for a row
    /// with no address, for a row that has one: here is the id, here is what to
    /// call it, and here is whether it is this machine's. It is what the crate
    /// KNOWS from the applied document, never a connection state nobody
    /// measured — the status of a deck in here is still whatever its own
    /// snapshot says when one arrives.
    ///
    /// Every connectable deck is listed, including the ones that have already
    /// reported: which of them the webview has heard from is the webview's own
    /// question, and an answer from here would be one the crate would have to
    /// keep in step with a stream it does not observe.
    pub observed: Vec<ObservedDeckDto>,
    /// The applied selection is **All Decks** (#1083).
    ///
    /// Under All Decks the selected deck's snapshot is the local deck's, only
    /// because the watcher and the tunnels need an endpoint. The webview's
    /// single-deck screens read this to show "Select a deck" instead of that
    /// content. It is on the snapshot rather than left to the webview's settings
    /// read because it then arrives WITH the content it qualifies: a start with
    /// All Decks stored cannot render local tiles while that read is in flight.
    /// A property of the applied document, like [`Self::fleet`], so every
    /// deck's snapshot carries the same value.
    pub all_decks: bool,
    /// PRD #1258 M4: this deck's host — disk per watched role, load per core,
    /// memory and the sample's age — as its daemon reports it through
    /// [`dot_agent_deck::daemon_client::DaemonClient::host_metrics`]. The
    /// desktop measures nothing itself: for a remote deck these are the remote
    /// machine's numbers.
    ///
    /// Absent when nothing was asked (a deck that is not connected) or the
    /// request failed; the webview then keeps the last answer it had for a
    /// connected deck. A daemon that does not report host metrics is
    /// [`HostMetricsReportDto::NotAvailable`], never absent and never zeros.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_metrics: Option<HostMetricsReportDto>,
    /// Issue #1965: the orchestration roles whose agent exited and whose pane
    /// nobody closed yet, from the same `ListAgents` reply as [`Self::agents`]
    /// (which no longer lists them). Empty from a daemon that does not report
    /// them, and on every path that issued no `ListAgents`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ended_roles: Vec<DesktopEndedRole>,
    /// PRD #1790 PR C (journal/restore/213, 214): this snapshot's place among
    /// every snapshot this app builds, taken when its agent list was read
    /// ([`next_snapshot_seq`]). A refresh can wait on a host-metrics answer
    /// after reading its list, so snapshots reach the webview out of the order
    /// they were read in; the webview folds none older than the newest it has
    /// folded for the deck, so a late one cannot put back records, a badge or a
    /// warning a newer one replaced.
    pub snapshot_seq: u64,
}

/// PRD #1790 PR C: the counter [`DesktopSnapshot::snapshot_seq`] is drawn from.
static SNAPSHOT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The next [`DesktopSnapshot::snapshot_seq`], one more than any drawn before
/// in this app. Drawn at the moment the snapshot's state was read: when its
/// `ListAgents` reply arrived, or when it was built from state already held.
pub(crate) fn next_snapshot_seq() -> u64 {
    SNAPSHOT_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
}

/// Issue #1965: one orchestration role whose agent exited, as the overview
/// draws it: which role, why, and the last lines its pane showed. `reason` and
/// `headline` are the daemon crate's own words
/// ([`dot_agent_deck::ended_role::EndedRole::reason`]), so the desktop and the
/// TUI cannot say it differently.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopEndedRole {
    pub pane_id: String,
    pub agent_id: String,
    pub role_index: usize,
    pub role_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orchestration_id: Option<String>,
    pub orchestration_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_title: Option<String>,
    pub reason: String,
    pub headline: String,
    pub last_output: Vec<String>,
    /// PRD #2662 M3: the badge of a role that ran in Substrate, in the daemon
    /// crate's words (`Substrate`, `Substrate · link lost`); absent for a
    /// local role, and from a daemon that predates it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement: Option<String>,
}

impl From<dot_agent_deck::ended_role::EndedRole> for DesktopEndedRole {
    fn from(ended: dot_agent_deck::ended_role::EndedRole) -> Self {
        Self {
            reason: ended.reason(),
            headline: ended.headline(),
            placement: ended.placement.as_ref().map(|p| p.badge()),
            pane_id: ended.pane_id,
            agent_id: ended.agent_id,
            role_index: ended.role_index,
            role_name: ended.role_name,
            orchestration_id: ended.orchestration_id,
            orchestration_name: ended.orchestration_name,
            display_title: ended.display_title,
            last_output: ended.last_output,
        }
    }
}

/// PRD #1258 M4: a deck's host sample as the webview reads it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum HostMetricsReportDto {
    /// The daemon does not advertise `host-metrics` (an older build, or one on
    /// a platform it cannot sample), so it was never asked.
    NotAvailable,
    Available {
        metrics: HostMetricsDto,
    },
}

/// PRD #1258 M4: the camelCase form of
/// [`dot_agent_deck::daemon_protocol::HostMetrics`]. Every reading the daemon
/// could not take is absent here too, so the webview shows `unknown` rather
/// than a zero.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostMetricsDto {
    pub disks: Vec<DiskUsageDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_per_cpu: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_used_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_available_bytes: Option<u64>,
    /// PRD #1258: the daemon's level for the load and for available memory,
    /// passed through as it judged them; absent from a daemon that predates
    /// levels, which the webview shows uncoloured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_level: Option<dot_agent_deck::daemon_protocol::HealthLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_level: Option<dot_agent_deck::daemon_protocol::HealthLevel>,
    pub sampled_at_ms: u64,
    /// How old the sample is as this snapshot leaves the bridge: the age the
    /// daemon reported plus the time the bridge has held the answer since.
    pub sample_age_ms: u64,
}

/// PRD #1258 M4: one watched role's filesystem, named by role, never by path.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskUsageDto {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub free_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    /// PRD #1258: the daemon's level for this filesystem's free space.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<dot_agent_deck::daemon_protocol::HealthLevel>,
}

impl HostMetricsReportDto {
    /// Map the daemon's answer, adding `held` — how long the bridge has kept
    /// it — to the sample's age so a cached answer does not claim to be as
    /// fresh as when it arrived.
    pub(crate) fn from_report(
        report: &dot_agent_deck::daemon_client::HostMetricsReport,
        held: std::time::Duration,
    ) -> Self {
        use dot_agent_deck::daemon_client::HostMetricsReport;
        match report {
            HostMetricsReport::NotAvailable => Self::NotAvailable,
            HostMetricsReport::Available(metrics) => Self::Available {
                metrics: HostMetricsDto {
                    // `DaemonClient::host_metrics` already refuses a reply
                    // over these bounds; bounding again here keeps the
                    // webview's work bounded for any report (audit A2).
                    disks: metrics
                        .disks
                        .iter()
                        .take(dot_agent_deck::daemon_protocol::MAX_DISK_ROLES)
                        .map(|disk| DiskUsageDto {
                            role: dot_agent_deck::submitted_prompt::truncate_on_char_boundary(
                                &disk.role,
                                dot_agent_deck::daemon_protocol::MAX_ROLE_BYTES,
                            ),
                            free_bytes: disk.free_bytes,
                            total_bytes: disk.total_bytes,
                            level: disk.level,
                        })
                        .collect(),
                    load_per_cpu: metrics.load_per_cpu.filter(|load| load.is_finite()),
                    cpu_count: metrics.cpu_count,
                    memory_used_bytes: metrics.memory_used_bytes,
                    memory_available_bytes: metrics.memory_available_bytes,
                    load_level: metrics.load_level,
                    memory_level: metrics.memory_level,
                    sampled_at_ms: metrics.sampled_at_ms,
                    sample_age_ms: metrics
                        .sample_age_ms
                        .saturating_add(u64::try_from(held.as_millis()).unwrap_or(u64::MAX)),
                },
            },
        }
    }
}

/// One deck the app connects to, named without having been heard from (PRD
/// #742 M14).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservedDeckDto {
    /// [`deck_wire_id`] — the same key this deck's own snapshot carries in
    /// [`DesktopConnection::deck_id`], so the webview can tell an entry here
    /// apart from a deck that has already reported by looking in one map.
    pub deck_id: String,
    /// [`deck_path_text`] — the socket path for a local deck, `user@host[:port]`
    /// for a remote one. The same string this deck's own snapshot will carry in
    /// [`DesktopConnection::socket_path`], so the group is named the same
    /// before and after it reports and nothing moves when it does.
    pub label: String,
    /// `"local"` or `"remote"`, from [`selection_fields`] — the half of
    /// [`DesktopConnection::deck_kind`] that is a property of the deck rather
    /// than of the handshake. It decides whether the group is called "Local
    /// deck" or called by its address.
    pub deck_kind: &'static str,
    /// A remote deck's name in the shared deck list — what `dot-agent-deck
    /// connect <name>` takes (issue #1426). Absent for the local deck and for
    /// a remote deck whose stored name is not a valid deck name, which is
    /// then named by [`Self::label`]. A validated slug
    /// ([`dot_agent_deck::deck_list::DeckName`]), so it needs no scrubbing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// One configured-but-unaddressed deck, as the fleet view renders it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnconfiguredDeckDto {
    /// [`crate::dto::unconfigured_deck_id`] — disjoint from every real
    /// `deck_id`, and what the webview keys this group on.
    pub deck_id: String,
    /// `user@host[:port]`, the same label a connected row would carry in
    /// [`DesktopConnection::socket_path`].
    pub label: String,
    /// Why there is nothing to show — the fleet view's idiom for
    /// [`crate::settings::SelectionFallback::NoRemoteSocket`], which says the
    /// same thing in the selector's.
    pub reason: String,
    /// The row's name in the shared deck list, as [`ObservedDeckDto::name`]
    /// carries a connectable deck's (issue #1426).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopConnection {
    pub status: ConnectionStatus,
    /// What this deck is CALLED, for a human to read — `Endpoint::describe()`.
    ///
    /// **A label, and never a key**, which is the distinction PRD #742 M5 put on
    /// the wire: see [`Self::deck_id`] for the value anything keying on a deck
    /// must use instead.
    pub socket_path: String,
    /// What this deck IS, for anything keying on it — `EndpointIdentity::wire_id()`
    /// (PRD #742 M5).
    ///
    /// # The defect this field closes
    ///
    /// The webview derived its per-deck key from [`Self::socket_path`], which is
    /// `Endpoint::describe()` — and `describe()` renders a remote deck as
    /// `user@host[:port]`, omitting the remote socket path, the identity file
    /// and the jump host. So two `[[endpoints.remote]]` rows pointing at one
    /// host with different `socket` values — **two daemons on one machine**,
    /// which is exactly what that field exists for — described identically,
    /// folded into ONE group, and their agents shared a `daemonId`. The
    /// composite `(daemonId, agentId)` key does not save that: the key
    /// component is the collision. The failure is silent, which is the worst
    /// part of it — the two decks alternate inside one group, last writer wins
    /// per emit, and the screen looks like one healthy deck.
    ///
    /// `EndpointIdentity` was introduced on PR #1035 *specifically* for the
    /// N-deck case and then stopped at the Rust boundary. This is it crossing.
    ///
    /// Opaque on purpose (`deck-<16 hex>`): it is a key, and `socket_path`
    /// beside it is what the UI renders. Stable across restarts — not because
    /// anything keys stored state on it today (PRD #742 M8 checked: every
    /// `localStorage` key the webview writes is scoped by runtime mode and none
    /// is per deck), but because this is the identity a per-deck preference
    /// would be keyed on, and `EndpointIdentity::wire_id`'s *Stability* section
    /// is where that argument and its two caveats live.
    pub deck_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The technical half of [`Self::error`] for an incompatible daemon: the
    /// declared breaks by name, the protocol number on each side, the two
    /// builds. The webview shows it behind a Technical details disclosure and
    /// never in the sentence, which says only what a user can act on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_detail: Option<String>,
    pub client_protocol_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_protocol_version: Option<u32>,
    pub client_build_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon_build_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running_agent_count: Option<usize>,
    /// True when the protocol version agreed on both sides and a **declared
    /// contract break** is what failed the handshake, so the webview may offer
    /// Connect anyway (issue #801).
    ///
    /// **Named for what used to set it**, which was a git-describe build-stamp
    /// difference the two builds' release digits did not excuse. Since #801 a
    /// stamp difference sets this — and refuses — never: the classification is
    /// over `daemon_protocol::CONTRACT_BREAKS`, which lives in the contract's own
    /// source rather than in a tag. The name is kept because it is the key the
    /// webview switches Connect anyway on, and renaming it across the bridge
    /// would buy nothing this doc comment does not.
    ///
    /// Always emitted, including as `false`, because the webview branches on it
    /// to decide whether an override exists: an absent field and an incompatible
    /// wire must not look the same. A protocol mismatch never sets it, which is
    /// what keeps the wire check unoverridable from the UI as well as from the
    /// bypass itself.
    pub build_stamp_mismatch_only: bool,
    /// `"local"` or `"remote"` — which kind of deck this connection is to
    /// (PRD #741 M7).
    ///
    /// Always emitted, for the same reason `build_stamp_mismatch_only` is: the
    /// webview branches on it to disable **Stop daemon** and **Replace daemon**,
    /// and an absent field must not read as "local".
    pub deck_kind: &'static str,
    /// Why **Replace daemon** is unavailable, when it is (PRD #741 M7).
    ///
    /// `Some` exactly when [`Self::deck_kind`] is `"remote"`. The sentence is
    /// `Endpoint::require_local("Replace daemon")`'s own. Replace starts the
    /// daemon bundled with this app, on *this* machine, so it has nothing to
    /// offer a deck on another one — Upgrade is that deck's remedy. It named
    /// Stop daemon too until issue #1073, which stops a remote deck over the
    /// wire verb instead; [`Self::stop_daemon_reason`] is Stop's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_only_reason: Option<String>,
    /// Why **Stop daemon** cannot act on this deck while it answers, or `None`
    /// when it can (issue #1073).
    ///
    /// The local deck can always be stopped: the pid stop reaches a daemon of
    /// any version. A remote deck can be stopped only over the wire verb
    /// (`AttachRequest::StopDaemon`, issue #1049), so this is `Some` for a
    /// remote deck whose `Hello` did not advertise it — read from the same
    /// capture as [`Self::project_actions_reason`]. `None` on a deck that is
    /// not answering, where no Stop is offered at all. Omitted from the wire
    /// when `None`, for that field's reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_daemon_reason: Option<String>,
    /// Why the app is talking to the local deck when the stored selection named
    /// another one (PRD #741 M7).
    ///
    /// `SelectionFallback`'s own sentence. Reported rather than folded into
    /// "connected": "that deck is gone" and "that deck has no socket path yet"
    /// are different things to tell a user, and a silent substitution is how a
    /// user ends up acting on the wrong machine's agents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection_fallback: Option<String>,
    /// Why the project-aware surfaces — choosing a project, preparing and
    /// activating an orchestration — are unavailable against this daemon (PRD #741 M8).
    ///
    /// **The field that replaces the build stamp as the thing a screen acts
    /// on.** It is derived from what the daemon ADVERTISED in its `Hello` reply,
    /// through `DaemonCapabilities::supports`, so it answers "can this deck do
    /// what I am about to ask" rather than "is this deck the same build as me" —
    /// the distinction issue #801 is about. A daemon that advertises no set at
    /// all is an older daemon and withholds every verb, which is why absence is
    /// a reason rather than a grant.
    ///
    /// `None` means available. Omitted from the wire when `None`, unlike
    /// [`Self::deck_kind`] and [`Self::build_stamp_mismatch_only`]: those two
    /// are branched on to decide whether a control EXISTS, where an absent field
    /// reading as `false` would be wrong. This one is a sentence to render, and
    /// "no sentence" is exactly what absence should mean.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_actions_reason: Option<String>,
    /// Why the New agent flow cannot start anything on this deck (PRD #1223):
    /// the deck does not advertise `list-directories`, and browsing is the
    /// only way the flow chooses a directory. `None` means it can; omitted from
    /// the wire when `None`, for [`Self::project_actions_reason`]'s reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_agent_reason: Option<String>,
    /// Whether the deck honours the New agent directory browser's listing
    /// options (issue #1240): it advertises `list-directories-options`, so the
    /// browser offers Show hidden, lists symlinked directories and sends its
    /// filter to the deck when the deck's own cap cut a listing short. Always on
    /// the wire, like [`Self::build_stamp_mismatch_only`]: the dialog branches
    /// on it to decide whether a control EXISTS.
    pub listing_options: bool,
    /// PRD #2557: whether the deck's daemon advertises `fleet-view`, so the
    /// dashboard may offer its Fleet mode (behind the experimental flag) and
    /// the webview may list, request and act on fleet views. `false` for an
    /// older daemon and a deck that is not answering. Always on the wire, like
    /// [`Self::listing_options`].
    pub fleet_view: bool,
    /// Whether to offer **Upgrade** for this deck (PRD #1487 D8), from
    /// `daemon_upgrade::upgrade_offer` over the handshake's daemon version —
    /// the one place the newer-only rule lives, so the webview never compares
    /// versions itself. `offered` only when the daemon's release is older than
    /// this app's; `unknown` when nothing answered or the version is unreadable.
    pub upgrade_offer: dot_agent_deck::daemon_upgrade::UpgradeOffer,
    /// Why this deck is not connected, and the one control to offer for it
    /// (issue #1490): **Start daemon** when no daemon is running there,
    /// **Reconnect** when one is or when the app cannot tell. Decided by
    /// `dot_agent_deck::daemon_start`; the webview only presents it.
    ///
    /// Present on every snapshot whose `status` is `disconnected` that the
    /// live bridge builds, and absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disconnected_reason: Option<DisconnectedReasonDto>,
    /// Issue #1637: agents whose hooks on this deck run an older
    /// `dot-agent-deck` (or, issue #1157, a deck that could not install hooks),
    /// from the daemon's `Hello` reply. Each carries the daemon's own remedy, so
    /// this app and the TUI show the same words. Omitted when empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hook_binary_notices: Vec<HookBinaryNoticeDto>,
    /// Issue #2330: the deck's pending in-deck approval requests — each an
    /// orchestration the deck refused to start because it is not approved as
    /// its config now reads — from the daemon's `Hello` reply, oldest first.
    /// Only from a daemon that advertises `trust-requests`. Omitted when empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub trust_requests: Vec<TrustRequestDto>,
    /// PRD #1886 part B: the deck's one-time "Let agents stop the deck?"
    /// question and its stored answer, from the daemon's `Hello` reply. Only
    /// from a daemon that advertises `agent-permissions`; omitted otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_permissions: Option<AgentPermissionsDto>,
    /// PRD #1666 part 2 (G-fix7c): on a connected snapshot, the daemon process
    /// whose `ListAgents` reply its agents are — the same value each
    /// [`DesktopAgent::incarnation`] carries, stated once for the deck so that
    /// a restarted deck listing no agents still names its process. The webview
    /// compares it with the one it last saw for the deck: another process is a
    /// deck restart, and the agents listed before it are named in one notice.
    /// Absent when the deck named none, and on a snapshot that is not
    /// connected.
    #[serde(skip_serializing_if = "Incarnation::is_unnamed")]
    pub incarnation: Incarnation,
}

/// One hook-binary notice as the webview reads it (issue #1637). Every string
/// is sanitized: a remote deck's daemon composed them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookBinaryNoticeDto {
    pub binary: String,
    pub agents: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub daemon_version: String,
    pub reason: dot_agent_deck::daemon_protocol::HookBinaryReason,
    pub remedy: String,
    /// The command the Copy button copies, exactly as shown. Dropped, not
    /// cleaned, when it carries anything a display would hide or alter (a
    /// control, bidi or line-separator character), so what is copied is
    /// always what is displayed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// Whether `command` can be shown and copied verbatim.
fn is_copyable_command(command: &str) -> bool {
    !command.is_empty()
        && command.len() <= dot_agent_deck::daemon_protocol::MAX_NOTICE_COMMAND_BYTES
        && !command.chars().any(|c| {
            c.is_control()
                || dot_agent_deck::untrusted_text::is_bidi_format_char(c)
                || matches!(c, '\u{2028}' | '\u{2029}')
        })
}

impl HookBinaryNoticeDto {
    pub(crate) fn new(notice: &dot_agent_deck::daemon_protocol::HookBinaryNotice) -> Self {
        let command = notice
            .command
            .as_deref()
            .filter(|command| is_copyable_command(command))
            .map(str::to_string);
        let mut remedy = safe_display_text(&notice.remedy);
        // A `Run:` whose command is dropped would end the strip with nothing
        // to run, so it reads as the daemon's no-command advice instead.
        if command.is_none() && remedy == dot_agent_deck::daemon_protocol::REMEDY_RUN {
            remedy = dot_agent_deck::daemon_protocol::REMEDY_UPGRADE_OR_REINSTALL.to_string();
        }
        Self {
            binary: safe_message(notice.binary.clone()),
            agents: notice
                .agents
                .iter()
                .map(|agent| safe_message(agent.clone()))
                .collect(),
            version: notice.version.clone().map(safe_message),
            daemon_version: safe_message(notice.daemon_version.clone()),
            reason: notice.reason,
            remedy,
            command,
        }
    }
}

/// The longest digest a [`TrustRequestDto`] carries: the daemon's is a SHA-256
/// in lowercase hex, 64 characters; anything longer is not one.
const TRUST_REQUEST_DIGEST_MAX_CHARS: usize = 128;

/// One pending in-deck approval request as the webview reads it (issue #2330).
/// The webview opens the review for it with `desktop_project_trust_state` on
/// `config_dir` and `orchestration`, approves with
/// `desktop_approve_project_trust`, and declines with
/// `desktop_deny_trust_request` naming `id`.
///
/// `project` and `asked_by` are display text and are escaped
/// (`untrusted_text::escape_control_and_bidi`, the review's own escaping),
/// since a remote deck's daemon composed them. `config_dir` and
/// `orchestration` are NOT: they are identifiers the webview sends back to
/// open and approve the review, and an escaped one names another directory or
/// orchestration, so a request about a name with a bidi character could never
/// be reviewed. The webview never renders them; what it shows of the
/// orchestration is the review's own, escaped, view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustRequestDto {
    /// The request's number in its daemon's lifetime.
    pub id: u64,
    /// The project the approval is kept under.
    pub project: String,
    /// The directory the refused attempt read the config from, verbatim: an
    /// identifier, never shown.
    pub config_dir: String,
    /// The orchestration's name, verbatim: an identifier, never shown.
    pub orchestration: String,
    /// The digest of the refused text, lowercase hex.
    pub digest: String,
    /// What tried to start it (`dispatch`, a schedule's name, …).
    pub asked_by: String,
}

impl TrustRequestDto {
    /// The request as the webview shows it, or `None` for one whose digest is
    /// not a digest (which a well-formed daemon never sends).
    pub(crate) fn new(request: &dot_agent_deck::daemon_protocol::TrustRequest) -> Option<Self> {
        let escape = dot_agent_deck::untrusted_text::escape_control_and_bidi;
        let digest_ok = !request.digest.is_empty()
            && request.digest.chars().count() <= TRUST_REQUEST_DIGEST_MAX_CHARS
            && request.digest.chars().all(|c| c.is_ascii_hexdigit());
        digest_ok.then(|| Self {
            id: request.id,
            project: escape(&request.project),
            config_dir: request.config_dir.clone(),
            orchestration: request.orchestration.clone(),
            digest: request.digest.clone(),
            asked_by: escape(&request.asked_by),
        })
    }
}

/// PRD #1886 part B: one pending "Let agents stop the deck?" question as the
/// webview reads it. `pane_name` and `folder` come from an agent's pane and
/// were bounded by the daemon; they are bounded again here
/// (`AgentPermissionRequest::sanitized`, finding 7) and the webview bounds them
/// a third time, rendering them as text nodes only. `request_id` is sent back
/// with the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPermissionRequestDto {
    pub request_id: String,
    pub key: &'static str,
    pub pane_id: String,
    pub pane_name: String,
    pub folder: String,
    pub asked_at: String,
}

/// PRD #1886 part B: the deck's question state, as the webview reads it.
/// `revision` moves on every agent's attempt and every answer, so a dialog
/// the person dismissed opens again when an agent asks again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPermissionsDto {
    pub revision: u64,
    pub requests: Vec<AgentPermissionRequestDto>,
    /// The stored answer for `stop-deck`; `None` while unanswered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_deck_allowed: Option<bool>,
}

impl AgentPermissionsDto {
    pub(crate) fn new(state: &dot_agent_deck::agent_permissions::AgentPermissionState) -> Self {
        let state = state.clone().sanitized();
        Self {
            revision: state.revision,
            requests: state
                .requests
                .into_iter()
                .map(|r| AgentPermissionRequestDto {
                    request_id: r.request_id,
                    key: r.key.as_str(),
                    pane_id: r.pane_id,
                    pane_name: r.pane_name,
                    folder: r.folder,
                    asked_at: r.asked_at,
                })
                .collect(),
            stop_deck_allowed: state
                .permissions
                .iter()
                .find(|p| p.key.as_str() == "stop-deck")
                .map(|p| p.allowed),
        }
    }
}

/// [`DesktopConnection::disconnected_reason`] on the wire.
///
/// `kind` is the state (`not-running`, `running-not-connected`, `unknown`),
/// `action` the control it earns (`start-daemon` or `reconnect`), `message`
/// the sentence to show, `detail` the technical half for a disclosure, and
/// `host` the machine the daemon runs on, as the confirm dialog names it
/// ("this machine", or `user@host[:port]`). `failure` names the problem when
/// `kind` is `unknown`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisconnectedReasonDto {
    pub kind: &'static str,
    pub action: dot_agent_deck::daemon_start::DisconnectedAction,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<dot_agent_deck::daemon_start::StartFailure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub host: String,
}

impl DisconnectedReasonDto {
    /// The DTO for `reason` on `endpoint`'s deck. Every string is sanitized:
    /// the detail can quote what a remote printed.
    pub(crate) fn new(
        endpoint: &Endpoint,
        reason: &dot_agent_deck::daemon_start::DisconnectedReason,
    ) -> Self {
        use dot_agent_deck::daemon_start::DisconnectedReason;
        let host = dot_agent_deck::daemon_start::host_label(endpoint);
        let (kind, failure) = match reason {
            DisconnectedReason::NotRunning => ("not-running", None),
            DisconnectedReason::RunningNotConnected => ("running-not-connected", None),
            DisconnectedReason::Unknown(problem) => ("unknown", Some(problem.failure)),
        };
        Self {
            kind,
            action: reason.action(),
            message: safe_message(reason.summary(&host)),
            failure,
            detail: reason.detail().map(safe_message),
            host: safe_message(host),
        }
    }
}

/// The three endpoint-shaped fields of [`DesktopConnection`], **for one deck**.
///
/// One function so the two construction sites — the classified handshake and
/// [`disconnected_snapshot`] — cannot disagree about whether the deck is
/// remote, which is the disagreement that would leave **Stop daemon** enabled
/// on exactly the screen state where it is most tempting to press.
///
/// # Two of the three now come from the argument, and one still does not
///
/// PRD #742 M3. `deck_kind` and `local_only_reason` are properties of **a**
/// deck: whether *this* deck runs on this machine, and therefore whether Stop
/// and Replace can act on it. They read the process-global selection until M3,
/// which is why the PRD's Scope names "per-deck connection state" — with a fleet
/// on screen, reading them off the selection would disable the lifecycle
/// controls for the whole view whenever the *selected* deck happened to be
/// remote, and enable them for a remote group whenever it happened to be local.
///
/// `selection_fallback` stays the selection's, because it describes the
/// selection rather than a deck — "the deck you chose is gone, so you are on
/// local". Attaching it to every group would be a claim about each of them.
/// **The narrow fact that makes reading it off the global correct here**: the
/// only selection observing more than one deck is
/// [`crate::settings::Selection::All`], whose `resolve()` returns the local deck
/// with no fallback at all, so a fleet never has one to misattribute; and every
/// other selection observes exactly the deck it resolved to, so the fallback is
/// that deck's by construction.
pub(crate) fn selection_fields(
    endpoint: &Endpoint,
) -> (&'static str, Option<String>, Option<String>) {
    let kind = match endpoint {
        Endpoint::Local(_) => "local",
        Endpoint::Remote(_) => "remote",
    };
    let local_only = endpoint
        .require_local("Replace daemon")
        .err()
        .map(|error| safe_display_text(error.to_string()));
    (kind, local_only, selected_deck().fallback)
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionStatus {
    Connected,
    Disconnected,
    Incompatible,
}

/// PRD #2662 M5a: one host an agent's network refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DesktopBlockedHost {
    pub host: String,
    pub count: u32,
    /// Unix seconds, the agent host's clock.
    pub last: u64,
}

/// PRD #2662 M5a: whether `name` reads as a DNS name (letters, digits,
/// hyphens and dots, at most 253 characters), so a host that reported
/// anything else shows nothing rather than text of its choosing.
pub fn is_host_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_')
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopAgent {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub rows: u16,
    pub cols: u16,
    pub agent_type: String,
    /// The BINARY this agent runs — `claude`, `opencode`, `pi`, `codex`,
    /// `devin` — **as the daemon reported it** ([`AgentRecord::cli_name`],
    /// issue #856). Copied through; never computed here.
    ///
    /// `agent_type` above is the wire IDENTITY and stays snake_case for the
    /// consumers that key on it; it is not a name anybody types. Rendering it
    /// showed Claude Code as `claude_code` and OpenCode as `open_code`, with
    /// `codex` right only by coincidence.
    ///
    /// **It used to be resolved here**, by looking `agent_type` up in this
    /// crate's own compiled-in `agent_registry` — the one entry PRD #819's M1
    /// ownership sweep classified as computed locally that no other issue
    /// covered. Which binary a running agent is, is a fact about the daemon's
    /// world: it forked the process. It could not diverge while
    /// `classify_handshake` demanded an exact `server_version` match plus
    /// matching build stamps, since both sides then compile one table by
    /// construction — but that is a property of the gate, and issue #801 exists
    /// to relax the gate.
    ///
    /// Absent — never a placeholder, and **never resolved from the local table**
    /// — whenever the daemon named no binary: an agent type whose spec has no
    /// `default_command` (`AgentType::None`, which carries `#[serde(other)]` and
    /// so absorbs a type from a NEWER daemon), a record reporting no type, or a
    /// daemon predating the field. Falling back here would reinstate exactly the
    /// divergence the field closes, so the webview renders nothing — the
    /// disposition `spawned_at_ms` and `last_activity_ms` already take.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cli_name: Option<String>,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_tool: Option<DesktopActiveTool>,
    pub tool_count: u32,
    /// The daemon's `SessionSnapshot.last_user_prompt` (PRD #745 M8) — the most
    /// recent prompt the operator sent this agent, and the honest answer to
    /// "what was this one asked to do".
    ///
    /// Absent, never a placeholder: an agent that has emitted no prompt event,
    /// a record with no `live` snapshot, and an older daemon all yield `None`,
    /// and `skip_serializing_if` keeps the key off the wire so the webview sees
    /// absence rather than an empty string it would have to special-case. The
    /// value is already control-stripped and byte-bounded by
    /// `daemon_client::sanitize_record_tab_membership`; the webview bounds and
    /// sanitises its own DISPLAY copy again at the render seam, because that
    /// scrub covers category `Cc` only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_user_prompt: Option<String>,
    /// Whether the daemon can deliver input to this agent right now, projected
    /// from `SessionSnapshot.live_target.writable` (PRD #745 M8). Replaces the
    /// webview's hardcoded `"unknown"`.
    ///
    /// Only the `writable` half is surfaced: the deck's model speaks
    /// read/write/none, and `TargetKind` (pty / tmux / sdk / process) is a
    /// daemon-side implementation detail no desktop surface consumes. Absent
    /// when the daemon declared no live target at all — which the TUI reads as
    /// the legacy live default, so the desktop must NOT read absence as
    /// "read-only".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub write_lease: Option<&'static str>,
    /// When the daemon last saw this agent do anything, as epoch milliseconds
    /// (`SessionSnapshot.last_activity_ms`, PRD #745 M9). Copied through
    /// unchanged: the daemon owns the instant, the webview owns the wording.
    ///
    /// Absent when the record carries no `live` snapshot — a daemon that
    /// restarted has no sessions, so it reports no activity times rather than
    /// resetting them all to "just now" — and absent from an older daemon that
    /// predates the field. Absence renders as nothing, never a placeholder.
    ///
    /// NOT clamped here. The daemon's value is producer-supplied and can land
    /// in the future, and the only seam that can decide what to do about that
    /// is the one that owns the OTHER clock: the webview compares it against
    /// its own `Date.now()`, absorbs ordinary skew, and refuses to relativise
    /// anything beyond it. Clamping here against the desktop process's clock
    /// would silently move a value the daemon reported, using a third clock
    /// that is not the one the comparison is made on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_activity_ms: Option<i64>,
    /// When the daemon spawned this agent's process, as epoch milliseconds
    /// (`AgentRecord.spawned_at_ms`, PRD #745 M11). Copied through unchanged,
    /// same split as `last_activity_ms`: the daemon owns the instant, the
    /// webview owns the wording.
    ///
    /// It comes off the REGISTRY record rather than the live session, which is
    /// what makes it answer a question `last_activity_ms` cannot: a session
    /// exists only once a hook event has arrived, so an agent that has never
    /// emitted one still reports a spawn time. Absent when the daemon did not
    /// spawn the process it is describing (an id-only reply from an older
    /// daemon) or predates the field — and absent means the column renders
    /// nothing, never a placeholder.
    ///
    /// NOT clamped here, for the reason spelled out on `last_activity_ms`: the
    /// desktop process holds a third clock, and the seam that owns the one the
    /// comparison is actually made against is the webview.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spawned_at_ms: Option<i64>,
    /// Issue #714: why the agent is `blocked` — present only beside
    /// `status: "blocked"`, copied from `SessionSnapshot.blocked`. Absent from an
    /// older daemon, which never reports the status either.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked: Option<DesktopBlocked>,
    /// Issue #1678: the background work the agent left running after its turn
    /// ended — commands and subagents still going, and since when — copied
    /// from `SessionSnapshot.background`. The daemon computes it; nothing here
    /// derives it from events or recounts it.
    ///
    /// Absent when there is nothing to show (no count above zero), when the
    /// record carries no live snapshot, and from a daemon predating the field.
    /// `since_ms` is NOT clamped here, for the reason `last_activity_ms` gives:
    /// the webview owns the clock the comparison is made against.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<DesktopBackground>,
    /// PRD #1541: the keys that interrupt this agent's turn and edit its
    /// prompt, **as the daemon served them** (`AgentRecord::prompt_keys`) —
    /// copied through, bounded by [`map_prompt_keys`], and never resolved from
    /// this crate's own registry, for the reason `cli_name` gives (issue #856).
    ///
    /// Absent when the daemon has no measured keys for the agent (Devin, an
    /// unrecognised type), when it predates the field, or when what it sent
    /// fails [`map_prompt_keys`]'s bounds. The voice surface refuses the
    /// command with a reason in every one of those cases.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_keys: Option<DesktopPromptKeys>,
    /// Issue #1496: the authoring kind this agent was started as —
    /// `dispatcher` or `schedule` — **as the daemon recorded
    /// it** (`AgentRecord::authoring_kind`), whichever client started it. The
    /// dashboard's kind filter reads it: an authoring agent is otherwise an
    /// ordinary dashboard pane, with nothing in `tab` to tell it apart.
    ///
    /// Absent for every other agent and from a daemon predating the field,
    /// whose authoring agents the webview then shows as single agents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authoring_kind: Option<AuthoringKind>,
    /// PRD #1666 §2.8: the daemon's summary of this agent's inbox
    /// (`AgentRecord::inbox`), which the tile's `✉N` / `delivered` line is
    /// drawn from. Absent from a daemon predating it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inbox: Option<DesktopInbox>,
    /// PRD #1666 §2.8: the deck's notice explaining an `error` status — a
    /// message it could not deliver — from the daemon's session record
    /// (`SessionSnapshot::delivery_notice`). Present only beside
    /// `status: "error"`, and scrubbed here like every other daemon text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery_notice: Option<String>,
    /// PRD #211: the agent's own words for its `error` or
    /// `waiting_for_input` status (`SessionSnapshot::status_reason`) — the
    /// error a failed turn reported, or what it waits on. Present only beside
    /// one of those statuses, and scrubbed here like every other agent text.
    /// The TUI card's reason row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_reason: Option<String>,
    /// PRD #1631: the question this agent is waiting on
    /// (`SessionSnapshot.pending_question`), every text field made safe to
    /// show, with whether each option can be answered by voice. Absent when
    /// the agent waits on nothing, and from a daemon that predates the field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_question: Option<DesktopPendingQuestion>,
    /// PRD #1666 part 3 (Q35): the deck is holding what the user typed into
    /// this agent's pane (`AgentRecord.input_held`, which the record carries
    /// whether or not the agent has sent a hook, Q35-20e), copied through: its
    /// cause is a wire value the webview words, and the rest are numbers.
    /// Absent while it holds nothing, and from a daemon predating the field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_held: Option<DesktopInputHeld>,
    /// PRD #1666 part 3 (Q35-20e): typing the deck held for this pane's
    /// previous agent generation was discarded when it retired
    /// (`AgentRecord.input_discarded`). Absent while there is none to report.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub input_discarded: bool,
    /// PRD #1666 part 3 (Q35): the outcomes of this agent's recently held
    /// answers that carried a client token
    /// (`SessionSnapshot.answer_settlements`), which the voice panel reads for
    /// its own token only. Absent while empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub answer_settlements: Vec<DesktopAnswerSettlement>,
    /// PRD #1401: the pull request this agent's work produced, copied through
    /// from `SessionSnapshot.pull_request`. Its fields are single words and its
    /// enum values snake_case, so the core type is the webview's shape as is.
    /// Absent when the record carries no `live` snapshot, the daemon knows of
    /// no PR, or the daemon predates the field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<dot_agent_deck::pull_request_info::PullRequestInfo>,
    /// PRD #2119: whether this agent's project already holds a
    /// `.dot-agent-deck.toml`, as the daemon reported it
    /// ([`AgentRecord::project_config_exists`]). Absent when the daemon did
    /// not say — no cwd, or a daemon predating the field — and the webview
    /// then keeps the Generate wording. Copied through; never computed here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_config_exists: Option<bool>,
    /// PRD #1790 PR C: why this running agent will not come back after a
    /// restart, the reason alone ([`AgentRecord::restore_warning`]), made safe
    /// to show. The tile puts the same lead in front of it as the TUI card
    /// does. Absent when the daemon did not say so, and from a daemon
    /// predating the field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restore_warning: Option<String>,
    /// PRD #2662 M2: where the agent runs when that is not this machine, as
    /// the badge reads (`Substrate`, `Substrate · starting`,
    /// `Substrate · reconnecting`): the same words the TUI's card shows
    /// ([`dot_agent_deck::agent_pty::PlacementView::badge`]). Absent for a
    /// local agent, and from a daemon predating the field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement: Option<String>,
    /// PRD #2662 M5a: the hosts the agent's network refused, the most recent
    /// first, for the blocked hosts list; absent when there are none, and
    /// from a daemon predating the field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_hosts: Option<Vec<DesktopBlockedHost>>,
    /// PRD #2662 M5a: the card's line, `Blocked: pypi.org (+2 more)`, in the
    /// TUI card's words ([`dot_agent_deck::agent_pty::PlacementView::blocked_line`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_line: Option<String>,
    /// PRD #2662 M5a (audit A12-1, A12-2): what the deck could not put in
    /// force for the agent's network, the sentence the TUI's Blocked hosts
    /// list shows ([`dot_agent_deck::agent_pty::PlacementView::network_note`]);
    /// absent when nothing, and from a daemon predating the field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_note: Option<String>,
    /// PRD #2662 M5b: when the newest of its work that is in the deck's
    /// repository was asked for, in Unix seconds, for the row's line
    /// ([`dot_agent_deck::agent_pty::PlacementView::work_line`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_saved_at: Option<u64>,
    /// PRD #2662 M5b: why its latest work is not saved; absent when it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_error: Option<String>,
    /// PRD #2662 M5b: it works on a project in Substrate, so its work can be
    /// asked for, also before any came back.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub on_project: bool,
    pub tab: DesktopTab,
    /// PRD #1666 part 2 (G-fix4): the daemon process this row was listed by,
    /// which the webview sends back with every action on the agent
    /// (`StopAgent`, `StopOrchestration`, a voice answer, opening its
    /// terminal). The action is then sent only to that process: after a
    /// restart, a successor that numbered an unrelated agent with this id is
    /// sent nothing, and the action fails with
    /// [`dot_agent_deck::daemon_client::AGENT_GONE_AFTER_RESTART`]. Absent
    /// from a daemon that names no process, and then every action on the agent
    /// is refused, an action sent without one included (G-fix5): such a
    /// daemon cannot be told from its successor.
    #[serde(skip_serializing_if = "Incarnation::is_unnamed")]
    pub incarnation: Incarnation,
}

/// PRD #1666 §2.8: the webview's view of an `InboxSummary`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopInbox {
    pub queued: usize,
    pub fetched: usize,
    pub undeliverable: usize,
    /// When the agent last acknowledged a message, RFC 3339.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_acked_at: Option<String>,
    /// `native`, `turn_end`, `doorbell` or `none` — the daemon's wire value.
    pub wake: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    /// PR #1735 fifth review (R5): nothing has woken the agent for its waiting
    /// messages, so the tile shows them as waiting to wake.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub wake_stalled: bool,
    /// PRD #1666 part 3, round 5-wake: why the deck holds the doorbell for the
    /// waiting messages (`possible_draft`, `awaiting_prompt`, `paste_open`),
    /// the daemon's wire value; `unknown` for one this build does not know.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wake_hold: Option<String>,
    /// PRD #1666 part 3 (Q35): beside `wake_hold` `cannot_check`, why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hold_detail: Option<DesktopHoldDetail>,
    /// PRD #1666 §6.5: the deck messages waiting on the user's Retry or
    /// Cancel. Sender and subject are display copies.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attention: Vec<DesktopInboxAttention>,
    /// PRD #1666 §11: `cli_too_old`, `adapter_too_old`, `not_armed`,
    /// `refresh_failed`, `refresh_failed_pi` or `hooks_too_old`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integration: Option<String>,
    /// PRD #1666 part 2 §2.7: the command that fixes `integration`, a display
    /// copy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integration_command: Option<String>,
    /// PRD #1666 §3: the deck's error recording receipts, a display copy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipts_degraded: Option<String>,
    /// PRD #1666 §7: delivered messages whose evidence pauses hand-outs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence_paused: Option<usize>,
    /// PRD #1666 part 3 (R-2): the refusal code the deck gave the agent's own
    /// request for its messages, while messages wait for it
    /// (`inbox_peer_unidentified`, …), a display copy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admission_refused: Option<String>,
    /// PRD #2050: the daemon's notice about a way the agent runs that the
    /// deck cannot fully support (OpenCode 2 on its shared service, a silent
    /// plugin, an OpenCode too old), as the sentence both clients show
    /// (`dot_agent_deck::agent_notice::AgentNotice::display_text`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_notice: Option<String>,
}

/// PRD #1666 part 3 (Q35): the webview's view of a `HoldDetail`.
///
/// **The strings are NOT scrubbed here**, unlike every other daemon text this
/// crate projects, and that is deliberate: the card shows a refused path's
/// control and bidi characters escaped (`holdDetailText` in
/// `desktop/src/lib/inboxWords.ts`, the TUI's `hold_detail_display`), so the
/// user sees what is actually in the path, and stripping them here would hide
/// the very characters that make it refused. They are bounded here to
/// [`MAX_HOLD_DETAIL_CHARS`] and reach the DOM
/// only through that escape, as text.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopHoldDetail {
    /// `filesystem`, `writable_directory`, `foreign_owner`, `acl`,
    /// `export_file`, `io` or `unknown`.
    pub cause: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_component: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filesystem: Option<String>,
}

/// PRD #1666 part 3 (Q35): the webview's view of an `InputHeld`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopInputHeld {
    pub generation: u64,
    /// `checking`, `check_not_opened`, `check_not_returned`,
    /// `after_your_ctrl_g`, `queue_full`, `check_blocked` or `unknown`.
    pub cause: String,
    pub held_ops: u32,
    pub held_bytes: u32,
    pub since_ms: u64,
}

/// PRD #1666 part 3 (Q35): the webview's view of an `AnswerSettlement`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopAnswerSettlement {
    pub question_id: String,
    pub revision: u64,
    pub client_token: u64,
    /// `written`, `partial`, `superseded`, `retired`, `write_failed` or
    /// `unknown`.
    pub outcome: String,
}

/// A serde enum's wire value, `unknown` for one with none.
fn wire_name(value: impl Serialize) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string())
}

/// The longest hold detail string the webview is sent, in characters: the
/// daemon's own bound on a `HoldDetail` string, which its reader already
/// applies, restated here because this crate does not name that module
/// (linkage-check rule 12).
const MAX_HOLD_DETAIL_CHARS: usize = 256;

/// `text` cut to [`MAX_HOLD_DETAIL_CHARS`].
fn bounded_hold_detail(text: &str) -> String {
    text.chars().take(MAX_HOLD_DETAIL_CHARS).collect()
}

/// PRD #1666 §6.4: one deck message a tile lists with its own Retry and
/// Cancel.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopInboxAttention {
    pub message_id: String,
    pub revision: u64,
    /// `uncertain`, `out_of_attempts`, `held_long` or `not_started`.
    pub kind: String,
    pub from_label: String,
    pub subject: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
}

/// PRD #1541: the webview's view of `agent_registry::PromptKeys` — the keys
/// voice control presses to interrupt a turn, clear the prompt and delete what
/// it typed. Field meanings are the daemon's; see `PromptKeys` there.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopPromptKeys {
    /// Write each step's bytes in order, pausing `pause_after_ms` after each.
    pub interrupt: Vec<DesktopKeyStep>,
    pub clear: DesktopClearKey,
    pub delete_char: DesktopDeleteCharKey,
}

/// PRD #1541: one write of an interrupt sequence.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopKeyStep {
    pub bytes: String,
    pub pause_after_ms: u32,
}

/// PRD #1541: the key that clears the prompt and how many presses it needs.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopClearKey {
    pub bytes: String,
    /// `per_wrapped_row` or `per_line` — the daemon's wire value. A rule this
    /// build does not know never reaches the webview: [`map_prompt_keys`]
    /// drops the whole set instead.
    pub presses: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_presses_per_write: Option<u32>,
    /// How long to wait between two writes of one clear, when it takes more
    /// than one; absent where back-to-back writes work.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pause_between_writes_ms: Option<u32>,
}

/// PRD #1541: the key that deletes one character, and the longest write the
/// agent keeps as typed text.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopDeleteCharKey {
    pub bytes: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_literal_write_chars: Option<u32>,
    /// PRD #211: the most deletes in one write, when the agent drops some
    /// from a larger burst (Antigravity: one); absent where a whole burst is
    /// exact.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_presses_per_write: Option<u32>,
    /// PRD #211: how long to wait between two writes of one deletion; absent
    /// where no pause is needed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pause_between_writes_ms: Option<u32>,
}

/// PRD #1631: the webview's view of the daemon's
/// [`dot_agent_deck::question::PendingQuestion`].
///
/// **Every text field is untrusted agent or model output**
/// (`docs/develop/voice-first-design.md` §6): the daemon caps and strips it on
/// arrival, and it goes through [`safe_display_text`] again here, because this
/// is the seam every desktop reader takes it from — the panel, and the voice
/// model's data turn. It is shown verbatim and never interpreted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopPendingQuestion {
    /// The daemon's id for the question — what an answer names, and what the
    /// voice panel's staleness check compares.
    pub id: String,
    /// `permission`, `choice`, `plan`, `confirm` or `unknown`.
    pub kind: String,
    /// `held`, `keys`, `unsupported` or `unknown` — how the deck would answer.
    pub channel: String,
    pub questions: Vec<DesktopQuestion>,
    /// What a permission or plan prompt is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<DesktopQuestionTool>,
    /// Whether the deck can answer this question at all: its channel is one
    /// the deck can use and at least one option is answerable.
    pub answerable: bool,
    /// The daemon's revision of the question (audit A4): which registration
    /// of it an answer is bound to. The webview echoes it with the answer, so
    /// a question replaced under the same id since it was read is refused
    /// rather than answered with a choice made for the old one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    /// PRD #1666 part 3 (Q35, OQ6): the daemon accepted an answer to this
    /// question and holds it until it can write it, so the voice panel shows
    /// it as queued. Its outcome is a settlement, never this clearing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub answer_queued: bool,
    /// Issue #2075: when the agent raised the question, in milliseconds since
    /// the Unix epoch, as its producer stamped it. The tile's `QUESTION <age>`
    /// badge and the one notification after N minutes count from it. Absent
    /// when the daemon reported no time (`0`), so the webview shows no age
    /// rather than one counted from 1970.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raised_at_ms: Option<i64>,
}

/// The tool a [`DesktopPendingQuestion`] asks about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopQuestionTool {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// One question of a [`DesktopPendingQuestion`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopQuestion {
    pub prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    pub multi_select: bool,
    pub options: Vec<DesktopQuestionOption>,
}

/// One option of a [`DesktopQuestion`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopQuestionOption {
    /// 1-based, the number the agent shows beside it.
    pub index: u32,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `allow_once`, `allow_always`, `deny`, `choice`, `free_text` or `unknown`.
    pub role: String,
    /// Whether the deck can send this option: not keyboard-only, a role this
    /// build knows, and a question channel the deck can use.
    pub answerable: bool,
    /// For `allow_always`: what "always" covers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// PR #1698: set when the number the agent draws beside this option is
    /// not certain — every number it may be, lowest first — because the agent
    /// may leave out an option before it, or this one. Such an option is
    /// named by its label, never chosen by a number said.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screen_numbers: Option<Vec<u32>>,
}

impl DesktopQuestionOption {
    /// Whether the agent draws `index` beside this option whatever it leaves
    /// out.
    pub fn number_certain(&self) -> bool {
        self.screen_numbers.is_none()
    }
}

impl DesktopPendingQuestion {
    /// The question `question_index` names, if there is one.
    pub fn question(&self, question_index: u32) -> Option<&DesktopQuestion> {
        self.questions.get(question_index as usize)
    }
}

impl DesktopQuestion {
    /// The option whose shown number is `index`, if there is one.
    pub fn option(&self, index: u32) -> Option<&DesktopQuestionOption> {
        self.options.iter().find(|option| option.index == index)
    }
}

/// PRD #1631: [`DesktopPendingQuestion`] from the daemon's question.
pub(crate) fn map_pending_question(
    question: &dot_agent_deck::question::PendingQuestion,
) -> DesktopPendingQuestion {
    use dot_agent_deck::question::{AnswerChannel, OptionRole, QuestionKind};
    let channel_answers = matches!(question.channel, AnswerChannel::Held | AnswerChannel::Keys);
    let questions: Vec<DesktopQuestion> = question
        .questions
        .iter()
        .map(|q| DesktopQuestion {
            prompt: safe_display_text(&q.prompt),
            header: q
                .header
                .as_deref()
                .map(safe_display_text)
                .filter(|header| !header.is_empty()),
            multi_select: q.multi_select,
            options: q
                .options
                .iter()
                .map(|option| DesktopQuestionOption {
                    index: option.index,
                    label: safe_display_text(&option.label),
                    description: option
                        .description
                        .as_deref()
                        .map(safe_display_text)
                        .filter(|description| !description.is_empty()),
                    role: match option.role {
                        OptionRole::AllowOnce => "allow_once",
                        OptionRole::AllowAlways => "allow_always",
                        OptionRole::Deny => "deny",
                        OptionRole::Choice => "choice",
                        OptionRole::FreeText => "free_text",
                        OptionRole::Unknown => "unknown",
                    }
                    .to_string(),
                    answerable: channel_answers && option.answerable(),
                    scope: option
                        .scope
                        .as_deref()
                        .map(safe_display_text)
                        .filter(|scope| !scope.is_empty()),
                    screen_numbers: (!q.number_certain(option)).then(|| q.screen_numbers(option)),
                })
                .collect(),
        })
        .collect();
    let answerable = questions
        .iter()
        .any(|q| q.options.iter().any(|option| option.answerable));
    DesktopPendingQuestion {
        id: question.id.clone(),
        kind: match question.kind {
            QuestionKind::Permission => "permission",
            QuestionKind::Choice => "choice",
            QuestionKind::Plan => "plan",
            QuestionKind::Confirm => "confirm",
            QuestionKind::Unknown => "unknown",
        }
        .to_string(),
        channel: match question.channel {
            AnswerChannel::Held => "held",
            AnswerChannel::Keys => "keys",
            AnswerChannel::Unsupported => "unsupported",
            AnswerChannel::Unknown => "unknown",
        }
        .to_string(),
        questions,
        tool: question.tool.as_ref().map(|tool| DesktopQuestionTool {
            name: safe_display_text(&tool.name),
            detail: tool
                .detail
                .as_deref()
                .map(safe_display_text)
                .filter(|detail| !detail.is_empty()),
        }),
        answerable,
        revision: question.revision,
        answer_queued: question.answer_queued,
        raised_at_ms: (question.raised_at_ms > 0).then_some(question.raised_at_ms),
    }
}

/// Issue #1678: the webview's view of a `BackgroundWork`. The background
/// aggregate carries counts and an instant, not subagent ids or command lines.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopBackground {
    /// Commands still running in their own session below the agent.
    pub commands: u32,
    /// Subagents started and not yet stopped.
    pub subagents: u32,
    /// When the oldest counted item started, epoch milliseconds on the
    /// daemon's clock; absent when the daemon has no start for any of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<i64>,
}

/// Issue #714: the webview's view of a `BlockedReason`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopBlocked {
    /// `usage_limit`, `credits_depleted` or `unknown` — the daemon's wire value.
    pub kind: &'static str,
    /// When the agent reported the block, epoch milliseconds.
    pub detected_at_ms: i64,
    /// The agent's own error message. Agent-controlled text, so scrubbed of
    /// control and bidi characters at this seam ([`safe_display_text`]) before
    /// the webview sees it, and rendered through `displayText` there as well.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// When the provider said the limit resets, epoch milliseconds — absent
    /// when it did not say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopActiveTool {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum DesktopTab {
    Dashboard,
    Mode {
        name: String,
    },
    Orchestration {
        name: String,
        role_index: usize,
        role_name: String,
        is_start_role: bool,
        /// The orchestration TAB's own working directory
        /// (`TabMembership::orchestration_cwd`), shared by every role pane in
        /// the tab and distinct from each pane's own `cwd` — an orchestrator
        /// and its workers may sit in different per-pane directories while
        /// belonging to one orchestration (PRD #745 M8). The overview states it
        /// once in the group header, which is what turns the per-row column
        /// into a differences column. `None` when the daemon reported none.
        #[serde(skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        display_title: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        orchestration_id: Option<String>,
        /// Issue #929: the daemon lists this agent as an on-demand instance,
        /// which closes alone and leaves no role of the orchestration
        /// unfilled. Set by the snapshot, from the reply's list of them.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        on_demand_instance: bool,
    },
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BootstrapOptions {
    pub start_if_missing: bool,
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum DesktopAction {
    Refresh,
    Bootstrap {
        #[serde(default)]
        start_if_missing: bool,
    },
    /// Start one plain agent on the deck `deck_id` names (PRD #1223 M3).
    StartAgent {
        /// The target deck's wire id — `connection.deckId`, the value
        /// [`DeckScope::resolve`] accepts — and **required**, which is the
        /// point. This arm used to read the applied selection through
        /// `trusted_daemon()`, and under **All Decks** that resolves to the
        /// local deck (#1083): the overview, the one screen that shows every
        /// deck at once, would have started the agent on whichever deck
        /// happened to be selected. A start with no deck is now refused at
        /// decode rather than defaulted, so there is no selection-reading path
        /// left to fall back to.
        deck_id: String,
        command: Option<String>,
        cwd: Option<String>,
        display_name: Option<String>,
        rows: Option<u16>,
        cols: Option<u16>,
        /// PRD #1223 M7: start an AUTHORING agent — the TUI's `schedule` or
        /// `dispatcher` option — whose seed the deck composes and delivers
        /// once the agent is ready. Absent is a plain
        /// agent, byte for byte what this action sent before.
        ///
        /// The crate's own closed enum rather than a string, so a kind this
        /// build does not know fails the decode instead of reaching a deck as a
        /// plain start with no seed — the failure the deck's capability gate
        /// exists to prevent, one hop earlier.
        #[serde(default)]
        authoring_kind: Option<AuthoringKind>,
        /// PRD #2662 M2: where the agent runs. Absent is `local`, byte for
        /// byte what this action sent before; `substrate` is sent to the deck
        /// only when it advertises Substrate agents.
        #[serde(default)]
        runs_in: Option<dot_agent_deck::daemon_protocol::RunsIn>,
    },
    /// Start one of a project's orchestrations on the deck `deck_id` names,
    /// the way the TUI's `Ctrl+n` does (PRD #1223 M6): no task prompt, the
    /// form's Name as the run's title, and every role run with the command its
    /// project config gives it — on the deck, which reads the config there.
    StartOrchestration {
        /// The target deck's wire id, required for [`Self::StartAgent`]'s
        /// reason.
        deck_id: String,
        /// The daemon-canonical project path the dialog's `ResolveProject`
        /// answered with, **verbatim**.
        path: String,
        /// The orchestration name as that reply offered it, verbatim.
        orchestration: String,
        /// The run's title — the form's Name. Absent when the Name is empty,
        /// which is the TUI's rule: the tab then takes the orchestration's name.
        #[serde(default)]
        display_title: Option<String>,
        /// The `configRevision` the dialog resolved against, echoed to
        /// `prepare-orchestration` so a config edited meanwhile is refused.
        #[serde(default)]
        config_revision: Option<String>,
        rows: Option<u16>,
        cols: Option<u16>,
    },
    StopAgent {
        /// The deck the agent runs on — `connection.deckId`, resolved with
        /// [`DeckScope::resolve`] exactly as the start actions resolve theirs
        /// (PRD #1223 U4). This arm read the applied selection until then, so
        /// under **All Decks**, which resolves to the local deck (#1083), an
        /// agent started on another deck from the overview could not be
        /// stopped without switching the selection first. Required, for
        /// [`Self::StartAgent`]'s reason: a stop with no deck is refused at
        /// decode rather than defaulted.
        deck_id: String,
        agent_id: String,
        /// PRD #1666 part 2 (G-fix4): the row's
        /// [`DesktopAgent::incarnation`], which the stop is bound to.
        #[serde(default)]
        incarnation: Incarnation,
        /// Issue #1958: close and KEEP the agent's dispatched worktree, whatever
        /// its state — the close dialog's "Close agent, keep worktree". Sent
        /// through `DaemonClient::stop_agent_keeping_worktree`, which refuses
        /// with nothing stopped when the deck cannot keep. Absent means false:
        /// an ordinary stop.
        #[serde(default)]
        keep_worktree: bool,
        /// PRD #2662 M5b: what becomes of the work of an agent in Substrate.
        #[serde(default)]
        work: ClosingWork,
        /// PRD #2662 M5b, with [`ClosingWork::Discard`]: the agents whose
        /// loss the person was shown and stopped anyway. The stop of any other
        /// agent in Substrate on a project still saves its work first (Qodo,
        /// PR #2732).
        #[serde(default)]
        discard: Vec<String>,
    },
    /// PRD #1223 U4 — close a whole orchestration: stop every role the
    /// webview's fleet entry lists for it, on the deck `deck_id` names,
    /// concurrently. The TUI's Ctrl+W does the same over its tab's panes
    /// (`close_panes_concurrently`); there is no orchestration-wide daemon
    /// verb, and this adds none — it is `StopAgent` fanned out.
    StopOrchestration {
        deck_id: String,
        roles: Vec<StopOrchestrationRole>,
        /// Issue #1958: keep the orchestration's dispatched worktree — "Close
        /// all N roles, keep worktree". Applied to EVERY role's stop, because
        /// the deck keeps the tree at whichever of them it handles first.
        /// Absent means false.
        #[serde(default)]
        keep_worktree: bool,
        /// PRD #2662 M5b: what becomes of the work of its agents in Substrate.
        #[serde(default)]
        work: ClosingWork,
        /// PRD #2662 M5b, with [`ClosingWork::Discard`]: the roles whose loss
        /// the person was shown and stopped anyway, by agent id. The stop of
        /// any other role in Substrate on a project still saves its work first
        /// (Qodo, PR #2732).
        #[serde(default)]
        discard: Vec<String>,
    },
    /// Stop the daemon of the deck `deck_id` names (issue #1073). It read the
    /// applied selection until then, so the overview could not stop a deck it
    /// was not on, and a remote deck could not be stopped at all. Required, for
    /// [`Self::StopAgent`]'s reason: a stop with no deck is refused at decode
    /// rather than defaulted to the selection.
    StopDaemon {
        deck_id: String,
        #[serde(default)]
        force: bool,
    },
    /// Relax the build-stamp comparison for the rest of this app session and
    /// hand back a freshly classified snapshot (issue #801). The allowance
    /// itself is an assertion by the user, not a parameter, and it can only
    /// ever relax the stamp check — the protocol check runs first and is never
    /// bypassed.
    AllowBuildMismatch {
        /// The deck whose refusal the user pressed Connect anyway on (issue
        /// #1472), resolved with [`DeckScope::resolve`]. The allowance is
        /// app-wide either way; what this names is the deck the action
        /// CONNECTS and reports on, so a refusal on a deck other than the
        /// selected one is answered for that deck. Absent means the selected
        /// deck, which is what every caller sent before.
        #[serde(default)]
        deck_id: Option<String>,
    },
    AttachTerminal {
        agent_id: String,
        on_output: JavaScriptChannelId,
        /// PRD #1666 part 2 (G-fix5): the row's
        /// [`DesktopAgent::incarnation`], which the attach is bound to. A
        /// caller that sends none names no process, and is refused.
        #[serde(default)]
        incarnation: Incarnation,
    },
    DetachTerminal {
        session_id: String,
    },
}

/// One role a [`DesktopAction::StopOrchestration`] stops: the deck's agent id,
/// and the name the confirmation showed — which is what a role whose stop could
/// not be confirmed is reported as. The name is display text only; nothing is
/// resolved by it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopOrchestrationRole {
    pub agent_id: String,
    pub name: String,
    /// PRD #1666 part 2 (G-fix4): the row's [`DesktopAgent::incarnation`],
    /// which this role's stop is bound to.
    #[serde(default)]
    pub incarnation: Incarnation,
}

/// PRD #2662 M5b: what a close does about the work its agents in Substrate
/// have not handed over yet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClosingWork {
    /// Nothing first: none of them runs in Substrate. A deck still refuses
    /// the stop of one whose work did not come back.
    #[default]
    Unasked,
    /// Bring it back first; what does not come back rejects the close with
    /// [`DesktopActionError::UnsavedWork`], and nothing is stopped.
    Save,
    /// The person was told what is lost, and chose Stop anyway: the work of
    /// the agents the action's `discard` names is lost, and the stop of any
    /// other agent in Substrate on a project saves its work first.
    Discard,
}

/// What the close dialog learns before it asks (issue #717 / #1958): the
/// dispatched worktree a close would leave holding uncommitted work, and
/// whether to offer "keep worktree".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeCloseReport {
    /// The worktree an ordinary close would KEEP because it holds (or may
    /// hold) uncommitted work. `null` when it would keep none.
    pub kept: Option<dot_agent_deck::daemon_protocol::KeptWorktree>,
    /// Issue #1958: the dispatched worktree to offer "…, keep worktree" for —
    /// set only when the deck advertises the keep AND the closed panes own a
    /// recorded worktree, whatever its state. `null` means offer no such
    /// choice, which is what an older deck always gets.
    pub keep_worktree: Option<String>,
}

/// What `desktop_run_action` rejects with (PRD #1223 audit F6).
///
/// **A bare string for every failure but one**, exactly as before this type
/// existed — `#[serde(untagged)]` serialises [`Self::Message`] as the string
/// itself, so every existing `catch` on the webview side reads the same value it
/// always read. The one exception is a launch whose rollback could not confirm
/// that every role it touched is stopped: that failure is an object carrying
/// the list as data, so the webview can put "these may still be running" in
/// front of the reader without parsing it back out of the prose — where it is
/// the LAST clause, after the primary error and every started role's name, and
/// so the first thing a display clamp cuts.
///
/// Serialize-only, so `untagged`'s deserialisation cost (see
/// `settings::StageSpec`) does not arise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DesktopActionError {
    Message(String),
    LaunchCleanup(DesktopLaunchCleanupFailure),
    /// PRD #1790 review R10: a refused Stop daemon, as the lines the TUI's
    /// Stop dialog shows for the same refusal (CLAUDE.md rule 22).
    StopRefused(DesktopStopRefusal),
    /// PRD #2662 M5b: a close that would lose work, which asks again.
    UnsavedWork(DesktopUnsavedWork),
}

/// A close of agents in Substrate whose work did not all come back — see
/// [`DesktopActionError::UnsavedWork`]. Nothing was stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopUnsavedWork {
    /// Every sentence on one string.
    pub message: String,
    /// What the close would lose, a sentence per agent, as the TUI's dialog
    /// words it. The key the webview tells this rejection by.
    pub unsaved_work: Vec<String>,
    /// The agent each sentence of `unsaved_work` is about, in its order: the
    /// ones Stop anyway names in its `discard`.
    pub lost_by: Vec<String>,
    /// What else failed in the same close, for the close's error line; the
    /// question is asked all the same (Qodo, PR #2732).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub also_failed: Option<String>,
}

/// A refused Stop daemon — see [`DesktopActionError::StopRefused`]. Built from
/// [`dot_agent_deck::daemon_stop::StopRefusalView`], the TUI's view of the same
/// refusal; the dialog's title and its "to stop anyway" line are the webview's
/// copies of `STOP_REFUSED_TITLE` and `STOP_ANYWAY_HINT`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopStopRefusal {
    /// Every line of the refusal on one string, for a reader with one line to
    /// spend.
    pub message: String,
    /// The daemon's refusal, word for word.
    pub summary: String,
    /// One line per agent that holds the stop up: its name and what would
    /// become of it, possibly empty. The key the webview tells this rejection by.
    pub stop_held_by: Vec<String>,
}

impl From<&dot_agent_deck::daemon_stop::StopRefusalView> for DesktopStopRefusal {
    fn from(view: &dot_agent_deck::daemon_stop::StopRefusalView) -> Self {
        Self {
            message: view.lines().join("\n"),
            summary: view.summary.clone(),
            stop_held_by: view.agents.clone(),
        }
    }
}

/// What `desktop_set_settings` rejects with (issue #1350's review).
///
/// A plain sentence — exactly what every failure rejected with before — except
/// for a save that failed **after** its deck edits reached the shared
/// `remotes.toml`: that rejects with `{ message, written }`, where `written` is
/// the settings as both files now hold them, so the webview can show what is
/// actually on disk instead of either the edit it asked for or the document it
/// had before. A save refused because the deck list changed outside the app
/// (`SaveFailure::deck_list_conflict`) wrote nothing and rejects the same way,
/// for the same reason: the window's copy is stale.
/// `desktop/src/lib/settingsError.ts` is the webview's half.
///
/// Serialize-only, like [`DesktopActionError`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum DesktopSettingsSaveError {
    Message(String),
    /// Boxed because it carries a whole `DesktopSettings` and is much the
    /// larger arm, so `clippy::result_large_err` would otherwise object.
    /// `untagged` serializes the box as its contents: the wire is unchanged.
    Partial(Box<DesktopPartialSettingsSave>),
}

/// A save whose deck edits landed and whose `desktop.toml` write did not, or
/// one refused as a deck-list conflict — see [`DesktopSettingsSaveError`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopPartialSettingsSave {
    /// The whole error, naming which half was saved, through [`safe_message`].
    pub message: String,
    /// The settings re-read from disk after the failure.
    pub written: RevisedSettings,
}

/// Issue #2663: a settings document as the app hands it to its window, with
/// the revision it was read or put into force at
/// ([`crate::settings::next_settings_revision`]): a save's and a rename's
/// reply, a failed save's re-read, and the deck-list event. Flattened, so the
/// wire is the document with one more key, `revision`, which the window reads
/// to drop a snapshot older than one it already holds. The document's own
/// deserializer ignores the key, so a document the window sends back with it
/// is read as before.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RevisedSettings {
    #[serde(flatten)]
    pub settings: crate::settings::DesktopSettings,
    pub revision: u64,
}

impl RevisedSettings {
    /// `settings`, stamped with the next revision now.
    pub fn stamp(settings: crate::settings::DesktopSettings) -> Self {
        Self {
            settings,
            revision: crate::settings::next_settings_revision(),
        }
    }
}

impl From<String> for DesktopSettingsSaveError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

/// A failed launch that could not confirm its cleanup — see
/// [`DesktopActionError`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopLaunchCleanupFailure {
    /// The whole error, as a string rejection would have carried it.
    pub message: String,
    /// Every role the launch started, or may have started, whose stop it could
    /// not confirm — each through [`safe_message`]. Never empty: a launch
    /// whose cleanup was confirmed rejects with a plain
    /// [`DesktopActionError::Message`].
    pub unconfirmed_stops: Vec<String>,
}

impl DesktopActionError {
    /// The sentence either variant carries.
    #[cfg(test)]
    pub fn message(&self) -> &str {
        match self {
            Self::Message(message) => message,
            Self::LaunchCleanup(failure) => &failure.message,
            Self::StopRefused(refusal) => &refusal.message,
            Self::UnsavedWork(unsaved) => &unsaved.message,
        }
    }

    /// PRD #2662 M5b: a close that would lose `lost`, a sentence per agent
    /// with the agent's id, and `also_failed` beside it.
    pub fn unsaved_work(lost: Vec<(String, String)>, also_failed: Option<String>) -> Self {
        let (lost_by, lost): (Vec<String>, Vec<String>) = lost
            .into_iter()
            .map(|(agent, one)| {
                let mut chars = one.chars();
                let first = chars.next().map(|c| c.to_uppercase().to_string());
                (
                    agent,
                    safe_message(format!("{}{}.", first.unwrap_or_default(), chars.as_str())),
                )
            })
            .unzip();
        let also_failed = also_failed.map(safe_message);
        let mut message = lost.join(" ");
        if let Some(also) = &also_failed {
            message = format!("{message} {also}");
        }
        Self::UnsavedWork(DesktopUnsavedWork {
            message,
            unsaved_work: lost,
            lost_by,
            also_failed,
        })
    }

    /// A launch failure, as the variant its cleanup calls for.
    pub fn launch(message: String, unconfirmed_stops: Vec<String>) -> Self {
        if unconfirmed_stops.is_empty() {
            return Self::Message(message);
        }
        Self::LaunchCleanup(DesktopLaunchCleanupFailure {
            message,
            unconfirmed_stops: unconfirmed_stops.iter().map(safe_message).collect(),
        })
    }
}

impl From<String> for DesktopActionError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<&str> for DesktopActionError {
    fn from(message: &str) -> Self {
        Self::Message(message.to_string())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopActionResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// PRD #1666 part 2 (G-fix7): for a start, the daemon process that
    /// answered it — the incarnation [`Self::agent_id`] (and every id in
    /// [`Self::agent_ids`]) was minted by. Absent for an action that started
    /// nothing; `null` for a start answered by a daemon that named no process.
    /// The webview waits for, and opens, the agent with this pair, so a
    /// restarted deck's agent under the same id is not taken for this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_incarnation: Option<Incarnation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal: Option<TerminalAttachResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub snapshot: DesktopSnapshot,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalAttachResult {
    pub session_id: String,
    pub agent_id: String,
    pub generation: u64,
    pub reused: bool,
    /// PRD #882 — the geometry the daemon has APPLIED for this agent, which is
    /// decided by its viewer policy (the last-focused client's viewer size, else
    /// the smallest viewport among every client attached to it, PRD #1105) and
    /// so is not necessarily the size this tile asked for.
    ///
    /// The frontend sizes its xterm grid from this rather than from
    /// `FitAddon.fit()`. Absent only when talking to a daemon that predates the
    /// policy, in which case the tile's own fit is the right answer — that
    /// daemon has no other client's constraint to tell us about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied_rows: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied_cols: Option<u16>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalGeometryEvent {
    pub session_id: String,
    pub agent_id: String,
    pub generation: u64,
    /// PRD #882 — the geometry the daemon just applied, pushed because another
    /// client attached, detached or resized this agent. The tile reshapes its
    /// xterm grid to match; without it the tile would keep parsing the agent's
    /// bytes at its own geometry while the PTY sits at somebody else's.
    pub rows: u16,
    pub cols: u16,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalStateEvent {
    pub session_id: String,
    pub agent_id: String,
    pub generation: u64,
    pub state: TerminalState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalState {
    Attached,
    End,
    Error,
}

// ---------------------------------------------------------------------------
// PRD #819 M6: the project surface, entirely daemon-sourced.
//
// These are the webview's shape for `crate::event::ResolvedProject` —
// camelCase, and carrying every daemon-supplied identity
// **byte for byte** alongside a separate, scrubbed, display-only twin.
//
// # PRD #819 audit fix (P2, finding 1): why there are two fields, not one
//
// The first version of this seam ran each value through [`safe_message`] and
// kept the result as the ONLY copy. That breaks the principle the whole PRD
// exists to establish — the daemon owns canonical identity — because the
// desktop stores these values and later sends them back: `path` becomes
// `PrepareOrchestration.cwd` and every `StartAgent.cwd`, an orchestration `name`
// becomes `StartOrchestration.name`, a role `name` becomes the pane's
// `display_name`, and `config_revision` is echoed back so a config
// edited under the picker is refused. Two concrete failures followed:
//
// * **Truncation, strictly inside the wire bounds.** `safe_message` cuts at
//   [`ERROR_MESSAGE_MAX_CHARS`] **characters** while the daemon accepts a
//   request path up to `agent_pty::CWD_MAX_LEN` (4096) **bytes**. A canonical
//   path of 2049..=4096 characters is valid on the wire in both directions and
//   was displayed AND submitted as a shorter, different path — so the launch
//   resolved somewhere other than where the user chose, or nowhere.
// * **Control stripping, which is worse than it first looks.** A canonical
//   path CAN carry an ASCII control byte — `canonicalize_project_dir` checks
//   UTF-8 and directory-ness, not control-freeness, and a filename may hold
//   any byte but `/` and NUL — while `is_valid_cwd` REJECTS those bytes, so
//   such a path is one the daemon will refuse on the way back. Scrubbing it
//   does not fix that; it converts a path the daemon would have refused
//   cleanly into a *different* path the daemon accepts, which may well be
//   another real project. Carried verbatim, the launch is refused with
//   `invalid-path`, which is the honest answer for a path this wire cannot
//   express.
// * `primary` was scrubbed and so was the `path` it is compared against for
//   the picker's ACTIVE marker, so the marker worked — but only because the
//   same mangling was applied to both. Fixing one field and not the other
//   would have broken it outright, which is why they move together.
//
// So the identity is carried verbatim and the escaping moved to a sibling
// field: `displayPath` / `displayName` are what the webview renders, `path` /
// `name` / `configRevision` are what goes back to the daemon. Rendering does
// not require mutating the value that is submitted, and `safe_message` keeps
// its job on the half that reaches a DOM text node — project and orchestration
// names are config content, so they are still untrusted text.
//
// Nothing here is persisted on either side. A selection is a property of the
// launch being assembled and dies with it — see the PRD's *Nothing remembers a
// project*.
// ---------------------------------------------------------------------------

/// The display-only twin of a daemon-supplied identity.
///
/// One named seam rather than a bare [`safe_message`] call per field, so the
/// two halves of every pair below are visibly a pair, and so `grep display_only`
/// finds every place a daemon identity is turned into renderable text.
fn display_only(identity: &str) -> String {
    safe_message(identity)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopResolvedProject {
    /// The canonical path the daemon resolved to, **byte for byte**. It may
    /// differ from the one that was sent — an alias or a symlink resolves
    /// elsewhere, and canonicalising changes the basename an empty
    /// orchestration name is derived from (PRD #220). This spelling is the one
    /// that propagates, so it is carried unmodified.
    pub path: String,
    /// [`Self::path`] made safe to render. Never sent anywhere.
    pub display_path: String,
    /// The canonical path's basename, made safe to render. Display-only.
    pub display_name: String,
    pub orchestrations: Vec<DesktopOrchestration>,
    /// Echoed back on the launch so a config edited between the picker and the
    /// spawn is refused rather than silently launched against — so **verbatim**:
    /// a re-spelled revision would fail the daemon's comparison for a reason
    /// nobody could see.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_revision: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopOrchestration {
    /// **Verbatim** — this goes back as `PrepareOrchestration.orchestration`, and a
    /// name the daemon offered must be a name the daemon can find again.
    pub name: String,
    /// [`Self::name`] made safe to render.
    pub display_name: String,
    pub default: bool,
    pub roles: Vec<DesktopOrchestrationRole>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopOrchestrationRole {
    /// **Verbatim** — the name the deck gives the role's pane as its
    /// `display_name` and its `TabMembership.role_name`.
    pub name: String,
    /// [`Self::name`] made safe to render.
    pub display_name: String,
    pub start: bool,
}

fn map_orchestration(orchestration: ProjectOrchestration) -> DesktopOrchestration {
    DesktopOrchestration {
        display_name: display_only(&orchestration.name),
        name: orchestration.name,
        default: orchestration.default,
        roles: orchestration
            .roles
            .into_iter()
            .map(|role| DesktopOrchestrationRole {
                display_name: display_only(&role.name),
                name: role.name,
                start: role.start,
            })
            .collect(),
    }
}

pub(crate) fn map_resolved_project(project: ResolvedProject) -> DesktopResolvedProject {
    // The display name is the canonical path's basename, derived HERE from the
    // path the daemon returned rather than carried separately: the two must name
    // the same directory, and a second field is a second thing to drift.
    //
    // It is split off the VERBATIM path and scrubbed afterwards, not off the
    // scrubbed one: truncating first can cut the basename off entirely, so the
    // order of those two steps is the difference between a shortened label and
    // the wrong label. The path itself is untouched by any of this — it is the
    // protocol identity and goes back to the daemon byte for byte.
    //
    // PRD #819 Greptile P2(e): PLATFORM-AWARE, and it used to split on `/`
    // alone. Project resolution is not refused on Windows — only
    // `PrepareOrchestration` is, with `unsupported-platform`, because only its
    // publish carries an owner-only guarantee it cannot deliver there. So a
    // Windows client lists and resolves, and a canonical Windows path
    // (`\\?\C:\Users\dev\project`) contains no `/` at all: the whole path
    // fell through to the `unwrap_or` and the picker labelled the project with
    // it. `Path::file_name` is the platform's own answer — under the Windows
    // target it separates on `\` as well as `/` and understands the `\\?\`
    // verbatim prefix, while on Unix it keeps a backslash as an ordinary
    // filename byte, which is exactly what a Unix filename containing one means.
    let basename = Path::new(project.path.as_str())
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(project.path.as_str());
    DesktopResolvedProject {
        display_path: display_only(&project.path),
        display_name: display_only(basename),
        path: project.path,
        orchestrations: project
            .orchestrations
            .into_iter()
            .map(map_orchestration)
            .collect(),
        config_revision: project.config_revision,
    }
}

// ---------------------------------------------------------------------------
// PRD #1223 M4 — the New agent dialog's two deck-targeted queries.
//
// Both answer about ONE named deck, and both can be answered "this deck cannot"
// — a deck that predates the verb — which is a state the dialog degrades on
// rather than an error, so it is a variant here rather than an `Err`. The
// shapes follow the project DTOs above: every path is carried **verbatim**,
// because it is what goes back to the daemon, and has a scrubbed display twin
// beside it where it is rendered.
// ---------------------------------------------------------------------------

/// One directory of a deck's filesystem as that deck listed it, or the deck's
/// answer that it has no listing verb.
#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum DesktopDirectoryListing {
    Listing {
        /// The daemon's canonical spelling of the directory, **byte for
        /// byte** — for a typed path, what the flow carries from here on.
        path: String,
        /// `path` made safe to render. Never sent anywhere.
        display_path: String,
        /// The parent's canonical path as the daemon computed it, which is
        /// what "up" sends. The webview never derives one by trimming `path`.
        #[serde(skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
        entries: Vec<DesktopDirectoryEntry>,
        /// The daemon's entry cap or time budget cut the listing short.
        truncated: bool,
    },
    /// The deck does not advertise `list-directories` — a deck older than PRD
    /// #1223. The dialog never asks such a deck (its connection carries
    /// `newAgentReason`, which disables it at the deck step), so this is the
    /// crate's own answer should one be asked anyway.
    Unsupported,
}

/// One subdirectory in a [`DesktopDirectoryListing`].
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopDirectoryEntry {
    /// The canonical path the daemon joined, **verbatim**: the string entering
    /// this directory sends back.
    pub path: String,
    /// The entry's name, made safe to render. Display-only.
    pub display_name: String,
    /// It holds a `.dot-agent-deck.toml` the daemon's project reader would open.
    pub is_project: bool,
    /// Issue #1240: the entry is a symlink the daemon listed by its target, so
    /// [`Self::path`] is where it leads and need not lie under the listing.
    pub is_symlink: bool,
}

/// Issue #1240: what the New agent dialog asks a deck to widen or narrow about
/// one listing. Every field defaults to off, which is the PRD #1223 listing.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesktopListingOptions {
    /// List `.`-named directories too.
    pub include_hidden: bool,
    /// List symlinks to directories too, by their targets.
    pub include_symlinks: bool,
    /// Keep only directories whose name contains this, before the deck's cap.
    pub filter: Option<String>,
}

impl DesktopDirectoryListing {
    /// The listing variant, built from the daemon reply's parts.
    ///
    /// Takes parts rather than the root crate's reply type because the desktop
    /// may not name that module: `xtask/linkage-check`'s rule 12 bounds which
    /// root modules the production desktop reaches across, and the module that
    /// owns the reply also owns a filesystem listing a client must never run.
    pub(crate) fn listing(
        path: String,
        parent: Option<String>,
        entries: impl IntoIterator<Item = (String, String, bool, bool)>,
        truncated: bool,
    ) -> Self {
        Self::Listing {
            display_path: display_only(&path),
            path,
            parent,
            entries: entries
                .into_iter()
                .map(
                    |(name, path, is_project, is_symlink)| DesktopDirectoryEntry {
                        path,
                        display_name: display_only(&name),
                        is_project,
                        is_symlink,
                    },
                )
                .collect(),
            truncated,
        }
    }
}

/// The orchestrations the New agent form can offer for one directory on one
/// deck (PRD #1223 M6) — the deck's `ResolveProject` answer, or why there is
/// nothing to offer.
#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum DesktopNewAgentOrchestrations {
    /// The directory is a project on that deck. Its `path` is the deck's
    /// canonical spelling, which is what the launch sends.
    Project(DesktopResolvedProject),
    /// The deck refused it with `ResolveProject`'s generic `unresolved` code —
    /// an ordinary directory, which is a normal answer here and not an error.
    NotProject,
    /// The deck cannot launch an orchestration from this flow, and `reason`
    /// says why: it lacks the project verbs (the connection's
    /// `projectActionsReason`) or cannot start a role with its configured
    /// command. The form withholds its orchestration chips and shows this.
    Unsupported { reason: String },
}

/// What the New agent form needs to know about one deck, or the deck's answer
/// that it cannot say.
#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum DesktopNewAgentOptions {
    /// The deck answered `new-agent-options` about itself.
    Deck {
        /// The deck host's configured `default_command`, **verbatim** — it is
        /// the Command field's first prefill and goes back on the start.
        #[serde(skip_serializing_if = "Option::is_none")]
        default_command: Option<String>,
        /// The deck host's configured `default_dir` (PRD #1223), canonical and
        /// already vetted by the deck — absent when unset or unusable. It is
        /// never rendered from here: the form sends it back as the first
        /// directory listing's path, and what the user reads is that
        /// listing's own `displayPath`.
        #[serde(skip_serializing_if = "Option::is_none")]
        default_dir: Option<String>,
        /// The agent registry the DECK was built with, in its order.
        agents: Vec<DesktopAgentOption>,
        /// The authoring kinds the deck can compose a seed for.
        authoring_kinds: Vec<String>,
        /// This deck's last New agent form command, plain or authoring: the
        /// deck's own value when it keeps one (issue #1540), shared with the
        /// TUI's form, and otherwise the one this app last started there.
        #[serde(skip_serializing_if = "Option::is_none")]
        last_command: Option<String>,
        /// Issue #2663: the `agents` ids installed on the deck's host, which
        /// the Dashboard's **Add a deck** picks from. Empty from a deck that
        /// detected none or predates the field.
        installed_agents: Vec<String>,
        /// PRD #2662 M2: the form offers "Run in: Substrate" — the deck
        /// advertises Substrate agents and its settings can start one. The
        /// TUI's form decides it with the same question
        /// (`DaemonClient::offers_substrate`).
        substrate: bool,
        /// PRD #2662 M5c: the deck's daemon can run agents in Substrate but
        /// its settings cannot offer it yet, and why (nothing or only part is
        /// set up). The form's Run in then offers Local and **Set up
        /// Substrate…**. Present only when `DaemonClient::offers_substrate_setup`
        /// says so, the TUI's question.
        #[serde(skip_serializing_if = "Option::is_none")]
        substrate_setup: Option<dot_agent_deck::substrate::placement::SetupState>,
        /// PRD #2662 M5c: where New agent starts this deck's agents unless the
        /// person chooses otherwise (`default_runs_in`), from the deck's offer; absent
        /// when the deck offers no Substrate or predates the setting.
        #[serde(skip_serializing_if = "Option::is_none")]
        default_runs_in: Option<dot_agent_deck::daemon_protocol::RunsIn>,
        /// PRD #2662 M5c: the sentence the form shows instead of Run in on a
        /// deck whose daemon predates Substrate
        /// ([`dot_agent_deck::daemon_protocol::SUBSTRATE_DAEMON_TOO_OLD`]).
        #[serde(skip_serializing_if = "Option::is_none")]
        substrate_notice: Option<String>,
        /// PRD #2662 M5c: the sentence the form shows when an orchestration is
        /// chosen on such a deck
        /// ([`dot_agent_deck::daemon_protocol::SUBSTRATE_ROLES_RUN_LOCALLY`]).
        #[serde(skip_serializing_if = "Option::is_none")]
        substrate_roles_notice: Option<String>,
    },
    /// The deck does not advertise `new-agent-options` — a deck older than PRD
    /// #1223 — so nothing here comes from it.
    Unsupported {
        /// The agent registry compiled into THIS app, which is the only one
        /// left to offer and is labelled as such by the form.
        desktop_agents: Vec<DesktopAgentOption>,
        #[serde(skip_serializing_if = "Option::is_none")]
        last_command: Option<String>,
        /// PRD #2662 M5c: such a deck predates Substrate too, so the form says
        /// so, as on a [`Self::Deck`] whose daemon does.
        #[serde(skip_serializing_if = "Option::is_none")]
        substrate_notice: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        substrate_roles_notice: Option<String>,
    },
}

/// PRD #2662 M5c: the two sentences a deck whose daemon predates Substrate
/// shows in the New agent form, or neither for any other deck.
pub(crate) fn substrate_notices(predates_substrate: bool) -> (Option<String>, Option<String>) {
    if predates_substrate {
        (
            Some(dot_agent_deck::daemon_protocol::SUBSTRATE_DAEMON_TOO_OLD.to_string()),
            Some(dot_agent_deck::daemon_protocol::SUBSTRATE_ROLES_RUN_LOCALLY.to_string()),
        )
    } else {
        (None, None)
    }
}

/// PRD #2662 M5c: what the form's Run in shows for a deck whose options
/// carry `offer` (their `substrate`) and `setup` (their `substrate_setup`),
/// given the two questions the TUI's form asks of the same deck (`offers` =
/// `DaemonClient::offers_substrate`, `offers_setup` =
/// `DaemonClient::offers_substrate_setup`): the setup state only while setup
/// is offered and Substrate is not, and the default only while Substrate is.
pub(crate) fn substrate_placement(
    offer: Option<&dot_agent_deck::substrate::placement::SubstrateOffer>,
    setup: Option<&dot_agent_deck::substrate::placement::SetupState>,
    offers: bool,
    offers_setup: bool,
) -> (
    Option<dot_agent_deck::substrate::placement::SetupState>,
    Option<dot_agent_deck::daemon_protocol::RunsIn>,
) {
    let setup = (offers_setup && !offers).then(|| setup.cloned()).flatten();
    let default = offers
        .then(|| offer.and_then(|offer| offer.default_runs_in))
        .flatten();
    (setup, default)
}

/// One entry of an agent registry, for the New agent form.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopAgentOption {
    /// The registry's stable key (`claude`, `opencode`, …), verbatim.
    pub id: String,
    /// The registry's display name (`Claude Code`), made safe to render.
    pub display_name: String,
    /// What choosing this agent writes into Command, **verbatim**.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_command: Option<String>,
}

impl DesktopAgentOption {
    pub(crate) fn new(id: String, display_name: &str, default_command: Option<String>) -> Self {
        Self {
            id,
            display_name: display_only(display_name),
            default_command,
        }
    }
}

/// The agent registry compiled into this app, projected the way a deck
/// projects its own for `new-agent-options`: each entry's first
/// `detect_basenames` value as the id, its display name, its default command, in
/// registry order — and an entry with no basename left out rather than given an
/// invented id.
///
/// This is the older-deck fallback's list and nothing else. A deck that answers
/// the query supplies its own, because the agents a spawn can use are the ones
/// the DECK's build knows.
pub(crate) fn desktop_agent_registry() -> Vec<DesktopAgentOption> {
    dot_agent_deck::agent_registry::ALL
        .iter()
        .filter_map(|spec| {
            Some(DesktopAgentOption::new(
                (*spec.detect_basenames.first()?).to_string(),
                spec.display_name,
                spec.default_command.map(str::to_string),
            ))
        })
        .collect()
}

/// Which of the app's experimental surfaces this desktop process shows (issue
/// #1198), for the webview to gate its render and navigation seams on.
///
/// Each field is ONE wrapper in the root crate's `features` module (CLAUDE.md
/// #9), called in this process — so the flag is the desktop's own, read from
/// this process's environment (`DOT_AGENT_DECK_EXPERIMENTAL`, or the file
/// `DOT_AGENT_DECK_FEATURES_CONFIG` names) with no project walk; see
/// [`crate::init_features`]. It is deliberately NOT the per-deck
/// `experimental` a deck reports in [`DesktopNewAgentOptions`]: these surfaces
/// belong to the app, not to any one deck, and the app observes several.
///
/// All `false` is the shipped default. The overview, the agent overlay and
/// Settings have no field because they are never gated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopFeatures {
    /// PRD #2557 — the overview's Fleet mode, the dispatcher's composed view.
    pub show_fleet_view: bool,
}

impl DesktopFeatures {
    /// The surfaces the process-global flag shows. Read through the wrappers
    /// on each call; the flag behind them is resolved once at startup.
    pub(crate) fn current() -> Self {
        use dot_agent_deck::features;
        Self {
            show_fleet_view: features::show_desktop_fleet_view(),
        }
    }
}

/// The STRING-SHAPE check the desktop may make on a path the **user** typed,
/// before spending a daemon round trip on it.
///
/// It touches no filesystem, and it deliberately cannot: whether that path is a
/// project is the daemon's answer, on the daemon's host. This rejects only what
/// is malformed as a request — empty, relative, control-bearing, oversized —
/// through the same `is_valid_orchestration_cwd` predicate the daemon validates
/// the wire field with, so the two agree about what is even askable.
pub(crate) fn validate_pasted_project_path(path: &str) -> Result<(), String> {
    if !is_valid_orchestration_cwd(path) {
        return Err(
            "enter an absolute directory path, without control characters, that the daemon can see"
                .into(),
        );
    }
    Ok(())
}

fn agent_type_name(agent_type: &AgentType) -> &'static str {
    match agent_type {
        AgentType::ClaudeCode => "claude_code",
        AgentType::OpenCode => "open_code",
        AgentType::Pi => "pi",
        AgentType::Codex => "codex",
        AgentType::Devin => "devin",
        AgentType::Antigravity => "antigravity",
        AgentType::None => "none",
    }
}

/// PRD #1541: the most steps an interrupt may take. The longest measured is
/// two (OpenCode's `ESC`, pause, `ESC`).
const PROMPT_KEY_MAX_STEPS: usize = 2;
/// PRD #1541: the bytes of every interrupt step — one `ESC`, alone in its write.
const PROMPT_KEY_INTERRUPT: &str = "\x1b";
/// PRD #1541: the clear key — `Ctrl+U` (NAK).
const PROMPT_KEY_CLEAR: &str = "\x15";
/// PRD #1541: the keys that delete one character — `DEL`, or `Backspace` as
/// `0x08`.
const PROMPT_KEY_DELETE_CHAR: [&str; 2] = ["\x7f", "\x08"];
/// PRD #1541: the most an interrupt may pause in total, summed over every step.
const PROMPT_KEY_INTERRUPT_BUDGET_MS: u64 = 2_000;
/// PRD #1541: the most a clear may pause in total between its writes.
const PROMPT_KEY_CLEAR_BUDGET_MS: u64 = 3_000;
/// PRD #211: the longest pause a deletion may take between two of its writes.
/// Antigravity's measured 20 ms, with room for a slower agent; past this a
/// "scratch that" of a long dictation would take minutes.
const PROMPT_KEY_DELETE_PAUSE_MAX_MS: u32 = 100;
/// PRD #1541: how many times the panel presses the clear key, by rule — a
/// mirror of `VOICE_CLEAR_PRESSES` in `desktop/src/components/VoiceControlPanel.tsx`,
/// which a clear's pause budget is computed against; the two must move
/// together, and `the_clear_press_mirror_matches_the_panel` fails when they
/// do not.
const PROMPT_KEY_CLEAR_PRESSES_PER_LINE: u64 = 32;
const PROMPT_KEY_CLEAR_PRESSES_PER_WRAPPED_ROW: u64 = 64;

/// PRD #1541: the daemon's prompt keys as the webview receives them — or
/// `None` when any part is out of bounds, so the voice surface refuses the
/// command rather than pressing half a key set. There is no local fallback.
///
/// The bounds are this client's own promises, kept at the seam where the
/// daemon's data enters, and they are an exact allowlist rather than a shape
/// check: an interrupt is one or two steps of exactly one `ESC` each, the
/// clear key is exactly `Ctrl+U`, and the delete key is exactly `DEL` or
/// `0x08`. Anything else — text after a control byte, `Ctrl+C` or `Ctrl+D`,
/// two `ESC`s in one write, an escape-encoded Enter or `Ctrl+C` (CSI-u), the
/// clear key offered as the delete key — drops the set. So do pauses over
/// budget (an interrupt's, summed, over 2 s; a clear's, over the writes the
/// panel would make, over 3 s), a per-write cap of zero, and a clear rule this
/// build does not know. A daemon owns the PTY these keys are written to, so
/// the bounds protect the desktop's behaviour rather than the agent from its
/// deck.
pub(crate) fn map_prompt_keys(
    keys: &dot_agent_deck::agent_registry::PromptKeys,
) -> Option<DesktopPromptKeys> {
    use dot_agent_deck::agent_registry::ClearPresses;

    if keys.interrupt.is_empty() || keys.interrupt.len() > PROMPT_KEY_MAX_STEPS {
        return None;
    }
    if keys
        .interrupt
        .iter()
        .any(|step| step.bytes != PROMPT_KEY_INTERRUPT)
    {
        return None;
    }
    let interrupt_pause: u64 = keys
        .interrupt
        .iter()
        .map(|step| u64::from(step.pause_after_ms))
        .sum();
    if interrupt_pause > PROMPT_KEY_INTERRUPT_BUDGET_MS {
        return None;
    }
    if keys.clear.bytes != PROMPT_KEY_CLEAR
        || !PROMPT_KEY_DELETE_CHAR.contains(&keys.delete_char.bytes.as_ref())
    {
        return None;
    }
    let (presses, total) = match keys.clear.presses {
        ClearPresses::PerWrappedRow => {
            ("per_wrapped_row", PROMPT_KEY_CLEAR_PRESSES_PER_WRAPPED_ROW)
        }
        ClearPresses::PerLine => ("per_line", PROMPT_KEY_CLEAR_PRESSES_PER_LINE),
        ClearPresses::Unknown => return None,
    };
    let per_write = match keys.clear.max_presses_per_write {
        Some(0) => return None,
        Some(cap) => u64::from(cap),
        None => total,
    };
    let clear_pause = (total.div_ceil(per_write) - 1)
        * u64::from(keys.clear.pause_between_writes_ms.unwrap_or(0));
    if clear_pause > PROMPT_KEY_CLEAR_BUDGET_MS {
        return None;
    }
    if keys.delete_char.max_presses_per_write == Some(0)
        || keys
            .delete_char
            .pause_between_writes_ms
            .is_some_and(|pause| pause > PROMPT_KEY_DELETE_PAUSE_MAX_MS)
    {
        return None;
    }
    Some(DesktopPromptKeys {
        interrupt: keys
            .interrupt
            .iter()
            .map(|step| DesktopKeyStep {
                bytes: step.bytes.to_string(),
                pause_after_ms: step.pause_after_ms,
            })
            .collect(),
        clear: DesktopClearKey {
            bytes: keys.clear.bytes.to_string(),
            presses,
            max_presses_per_write: keys.clear.max_presses_per_write,
            pause_between_writes_ms: keys.clear.pause_between_writes_ms,
        },
        delete_char: DesktopDeleteCharKey {
            bytes: keys.delete_char.bytes.to_string(),
            // PRD #211: on a paced key this is the per-write cap, the bound a
            // client that bursts its deletes needs; this client paces, and the
            // agent claims no collapse limit
            // (`agent_registry::DeleteCharKey::max_literal_write_chars`).
            max_literal_write_chars: keys
                .delete_char
                .max_literal_write_chars
                .filter(|_| keys.delete_char.max_presses_per_write.is_none()),
            max_presses_per_write: keys.delete_char.max_presses_per_write,
            pause_between_writes_ms: keys.delete_char.pause_between_writes_ms,
        },
    })
}

fn session_status_name(status: &SessionStatus) -> &'static str {
    match status {
        SessionStatus::Thinking => "thinking",
        SessionStatus::Working => "working",
        SessionStatus::Compacting => "compacting",
        SessionStatus::WaitingForInput => "waiting_for_input",
        SessionStatus::Idle => "idle",
        SessionStatus::Error => "error",
        SessionStatus::Blocked => "blocked",
        // Issue #1757: its own word, never Needs input's `waiting_for_input`.
        SessionStatus::Waiting => "waiting",
        SessionStatus::Unknown => "unknown",
    }
}

/// The orchestration arm deliberately binds EVERY field rather than ending in a
/// `..` rest pattern. The rest pattern is what silently swallowed
/// `orchestration_cwd` for as long as this function has existed (PRD #745 M8):
/// the daemon sent it, the desktop parsed it, and nothing here copied it out.
/// Binding them all makes the next field added to `TabMembership` a compile
/// error at this seam instead of another quietly dropped column.
fn map_tab(tab: Option<&TabMembership>) -> DesktopTab {
    match tab {
        None => DesktopTab::Dashboard,
        Some(TabMembership::Mode { name }) => DesktopTab::Mode { name: name.clone() },
        Some(TabMembership::Orchestration {
            name,
            role_index,
            role_name,
            is_start_role,
            orchestration_cwd,
            display_title,
            orchestration_id,
        }) => DesktopTab::Orchestration {
            name: name.clone(),
            role_index: *role_index,
            role_name: role_name.clone(),
            is_start_role: *is_start_role,
            cwd: orchestration_cwd.clone(),
            display_title: display_title.clone(),
            orchestration_id: orchestration_id.clone(),
            on_demand_instance: false,
        },
    }
}

/// The webview's read/write/none vocabulary for a daemon `LiveTarget`.
///
/// Only [`Writable`] is consulted — it is the half that answers "can the deck
/// type into this pane right now". `Writable::None` is also serde's
/// forward-compat catch-all, so a `writable` value a future daemon invents
/// lands on the SAFE, non-writable answer rather than being dressed up as a
/// live target.
fn write_lease_name(writable: &Writable) -> &'static str {
    match writable {
        Writable::Live => "write",
        Writable::HistoryOnly => "read",
        Writable::None => "none",
    }
}

pub(crate) fn map_agent(record: AgentRecord) -> DesktopAgent {
    let live = record.live.as_ref();
    // The wire identity, resolved with the same precedence the DAEMON uses to
    // resolve the binary name beside it (`AgentRecord::reported_agent_type`) —
    // which is what keeps the two from disagreeing about which agent this is.
    let reported_type = live
        .and_then(|snapshot| snapshot.agent_type.as_ref())
        .or(record.agent_type.as_ref());
    let agent_type = reported_type
        .map(agent_type_name)
        .unwrap_or("none")
        .to_string();
    let status = live
        .map(|snapshot| session_status_name(&snapshot.status))
        .unwrap_or("running")
        .to_string();
    let active_tool = live
        .and_then(|snapshot| snapshot.active_tool.as_ref())
        .map(|tool| DesktopActiveTool {
            name: tool.name.clone(),
            detail: tool.detail.clone(),
        });
    let tool_count = live.map(|snapshot| snapshot.tool_count).unwrap_or(0);
    let last_user_prompt = live.and_then(|snapshot| snapshot.last_user_prompt.clone());
    let write_lease = live
        .and_then(|snapshot| snapshot.live_target.as_ref())
        .map(|target| write_lease_name(&target.writable));
    let last_activity_ms = live.and_then(|snapshot| snapshot.last_activity_ms);
    let pull_request = live.and_then(|snapshot| snapshot.pull_request.clone());
    // Issue #714: only beside the status it explains.
    let blocked = live
        .filter(|snapshot| snapshot.status == SessionStatus::Blocked)
        .and_then(|snapshot| snapshot.blocked.as_ref())
        .map(|reason| DesktopBlocked {
            kind: reason.kind.as_wire(),
            detected_at_ms: reason.detected_at_ms,
            detail: reason
                .detail
                .as_deref()
                .map(safe_display_text)
                .filter(|detail| !detail.is_empty()),
            resets_at_ms: reason.resets_at_ms,
        });
    // Issue #1678: the daemon's aggregate, only when it has something to show.
    let background = live
        .and_then(|snapshot| snapshot.background)
        .filter(|work| !work.is_empty())
        .map(|work| DesktopBackground {
            commands: work.commands,
            subagents: work.subagents,
            since_ms: work.since_ms,
        });
    // PRD #745 M11: off the RECORD, not the live snapshot — the daemon knows
    // when it spawned a process whether or not that process has ever emitted an
    // event.
    let spawned_at_ms = record.spawned_at_ms;
    // Issue #856: copied through from the daemon, which forked the process and
    // holds the answer. There is deliberately NO fallback to this crate's own
    // `agent_registry` — a fallback would reinstate the divergence the field
    // closes, and make the change cosmetic.
    let cli_name = record.cli_name;
    // PRD #1541: the daemon's keys, bounded — never this crate's own registry.
    let prompt_keys = record.prompt_keys.as_ref().and_then(map_prompt_keys);
    let tab = map_tab(record.tab_membership.as_ref());
    // Inline rather than a helper naming `InboxSummary`'s module, which is the
    // daemon's and outside what this crate reaches across (linkage-check rule 12).
    let inbox = record.inbox.as_ref().map(|summary| DesktopInbox {
        queued: summary.queued,
        // PRD #1666 S11: a claimed job is taken and not yet acknowledged, which
        // is what the card counts as fetched; the TUI counts it the same way.
        fetched: summary.fetched + summary.claimed,
        undeliverable: summary.undeliverable,
        last_acked_at: summary.last_acked_at.map(|at| at.to_rfc3339()),
        wake: serde_json::to_value(summary.wake)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_else(|| "none".to_string()),
        component: summary.component.as_deref().map(safe_display_text),
        wake_stalled: summary.wake_stalled,
        wake_hold: summary.wake_hold.and_then(|hold| {
            serde_json::to_value(hold)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
        }),
        hold_detail: summary
            .hold_detail
            .as_ref()
            .map(|detail| DesktopHoldDetail {
                cause: wire_name(detail.cause),
                path_component: detail.path_component.as_deref().map(bounded_hold_detail),
                filesystem: detail.filesystem.as_deref().map(bounded_hold_detail),
            }),
        attention: summary
            .notices
            .attention
            .iter()
            .filter_map(|item| {
                let kind = serde_json::to_value(item.kind).ok()?.as_str()?.to_string();
                Some(DesktopInboxAttention {
                    message_id: item.message_id.clone(),
                    revision: item.revision,
                    kind,
                    from_label: safe_display_text(&item.from_label),
                    subject: safe_display_text(&item.subject),
                    task_id: item.task_id.clone(),
                })
            })
            .collect(),
        integration: summary
            .notices
            .integration
            .and_then(|notice| serde_json::to_value(notice).ok())
            .and_then(|value| value.as_str().map(str::to_string)),
        integration_command: summary
            .notices
            .integration_command
            .as_deref()
            .map(safe_display_text),
        receipts_degraded: summary
            .notices
            .receipts_degraded
            .as_deref()
            .map(safe_display_text),
        evidence_paused: summary.notices.evidence_paused,
        admission_refused: summary
            .notices
            .admission_refused
            .as_deref()
            .map(safe_display_text),
        agent_notice: summary
            .notices
            .agent_notice
            .as_ref()
            .map(|notice| safe_display_text(notice.display_text()))
            .filter(|text| !text.is_empty()),
    });
    let delivery_notice = live
        .filter(|snapshot| snapshot.status == SessionStatus::Error)
        .and_then(|snapshot| snapshot.delivery_notice.as_deref())
        .map(safe_display_text)
        .filter(|notice| !notice.is_empty());
    let status_reason = live
        .filter(|snapshot| {
            matches!(
                snapshot.status,
                SessionStatus::Error | SessionStatus::WaitingForInput
            )
        })
        .and_then(|snapshot| snapshot.status_reason.as_deref())
        .map(safe_display_text)
        .filter(|reason| !reason.is_empty());
    let pending_question = live
        .and_then(|snapshot| snapshot.pending_question.as_ref())
        .map(map_pending_question);
    // Q35-20e (U3-04): from the record, which carries it for a generation
    // that has sent no hook; the live snapshot's copy is the same value.
    // Bound to the record's own generation where its id names one, as the
    // TUI binds it (`PaneHeld::new`).
    let generation: Option<u64> = record.id.parse().ok();
    let input_held = record
        .input_held
        .as_ref()
        .or(live.and_then(|snapshot| snapshot.input_held.as_ref()))
        .filter(|held| generation.is_none_or(|generation| held.generation == generation))
        .map(|held| DesktopInputHeld {
            generation: held.generation,
            cause: wire_name(held.cause),
            held_ops: held.held_ops,
            held_bytes: held.held_bytes,
            since_ms: held.since_ms,
        });
    // Q35-20e: never a generation's own: the notice names the one it
    // replaced.
    let input_discarded = record
        .input_discarded
        .as_ref()
        .zip(generation)
        .is_some_and(|(discarded, generation)| discarded.generation < generation);
    let answer_settlements = live
        .map(|snapshot| {
            snapshot
                .answer_settlements
                .iter()
                .map(|settlement| DesktopAnswerSettlement {
                    question_id: settlement.question_id.clone(),
                    revision: settlement.revision,
                    client_token: settlement.client_token,
                    outcome: wire_name(settlement.outcome),
                })
                .collect()
        })
        .unwrap_or_default();

    DesktopAgent {
        id: record.id,
        pane_id: record.pane_id_env,
        display_name: record.display_name,
        cwd: record.cwd,
        rows: record.rows,
        cols: record.cols,
        agent_type,
        cli_name,
        status,
        active_tool,
        tool_count,
        last_user_prompt,
        write_lease,
        last_activity_ms,
        spawned_at_ms,
        blocked,
        background,
        prompt_keys,
        authoring_kind: record.authoring_kind,
        inbox,
        delivery_notice,
        status_reason,
        pending_question,
        input_held,
        input_discarded,
        answer_settlements,
        pull_request,
        project_config_exists: record.project_config_exists,
        // PRD #1790 PR C (journal/restore/138, 166): none while an agent the
        // deck cannot resume reports in the pane, as the TUI's card.
        restore_warning: dot_agent_deck::launch_mark::card_warning(
            live.and_then(|snapshot| snapshot.reporting_agent_type.as_ref()),
            record.restore_warning.as_deref(),
        )
        .and_then(dot_agent_deck::launch_mark::display_reason),
        // PRD #2662 M2: the badge words the TUI's card shows.
        placement: record.placement.as_ref().map(|p| p.badge()),
        // PRD #2662 M5a: the names come from the agent's network, through its
        // host; they are bounded and checked like any other daemon text.
        blocked_hosts: record.placement.as_ref().and_then(|p| {
            let hosts: Vec<DesktopBlockedHost> = p
                .blocked
                .iter()
                .flatten()
                .filter(|b| is_host_name(&b.host))
                .map(|b| DesktopBlockedHost {
                    host: b.host.clone(),
                    count: b.count,
                    last: b.last,
                })
                .collect();
            (!hosts.is_empty()).then_some(hosts)
        }),
        blocked_line: record
            .placement
            .as_ref()
            .filter(|p| p.blocked.iter().flatten().all(|b| is_host_name(&b.host)))
            .and_then(|p| p.blocked_line()),
        network_note: record
            .placement
            .as_ref()
            .and_then(|p| p.network_note.clone()),
        work_saved_at: record.placement.as_ref().and_then(|p| p.work_saved_at),
        work_error: record.placement.as_ref().and_then(|p| p.work_error.clone()),
        on_project: record.placement.as_ref().is_some_and(|p| p.on_project),
        tab,
        // Stamped by the snapshot that lists this record, which knows which
        // daemon process answered (`daemon_bridge::connected_snapshot`).
        incarnation: Incarnation::default(),
    }
}

pub(crate) fn safe_message(message: impl AsRef<str>) -> String {
    message
        .as_ref()
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .take(ERROR_MESSAGE_MAX_CHARS)
        .collect()
}

/// Display text for a value a **settings document** supplied, scrubbed of
/// control *and* bidi characters (PRD #741 M7).
///
/// [`safe_message`] is not enough here and the difference is the whole point:
/// its `char::is_control` test covers general category `Cc`, so the bidi
/// formatting codepoints (category `Cf`) pass through it intact. A single
/// `U+202E` in a settings-supplied host visually reverses the text after it and
/// can swallow the siblings printed beside it — and the connection footer's
/// whole job is telling the user which deck they are talking to, which makes
/// this the one place a mis-rendered endpoint has a direct security
/// consequence.
///
/// The policy is `untrusted_text::strip_control_and_bidi`'s, which the webview's
/// own `displayText.ts` mirrors character for character; routing through the
/// Rust function rather than restating it is what keeps the two ends from
/// drifting. `keep_newlines: false` because an endpoint label is one line.
///
/// Bounded afterwards by [`safe_message`]'s character cap, which is a second
/// line of defence rather than a duplicate: every endpoint field is already
/// byte-bounded by its own newtype, but this function is the seam and the seam
/// should not depend on that.
pub(crate) fn safe_display_text(text: impl AsRef<str>) -> String {
    safe_message(dot_agent_deck::untrusted_text::strip_control_and_bidi(
        text.as_ref(),
        false,
    ))
}

/// The deck this app is talking to, and why (PRD #741 M7).
///
/// `fallback` is `Some` when the stored selection could not be honoured and the
/// local deck was substituted — "that deck is gone" and "that deck has no
/// socket path yet" are different things to tell a user, and neither is
/// "connected to local".
///
/// `all_decks` is `true` under **All Decks**, where `endpoint` is the local
/// deck only because the plumbing needs one (see
/// `crate::settings::EndpointSettings::resolve`). It is what lets an operation
/// that acts on one deck refuse instead of taking that local deck as the
/// user's choice — [`DeckScope::one_selected`] (#1083).
#[derive(Debug, Clone)]
pub(crate) struct SelectedDeck {
    pub(crate) endpoint: Endpoint,
    pub(crate) fallback: Option<String>,
    pub(crate) all_decks: bool,
}

impl Default for SelectedDeck {
    fn default() -> Self {
        Self {
            endpoint: crate::local_deck::local_endpoint(),
            fallback: None,
            all_decks: false,
        }
    }
}

/// Why an operation that acts on ONE deck refused to run under **All Decks**
/// (#1083). The webview gates these operations behind its "Select a deck"
/// state first, so this is the backstop a user should not normally see — and
/// it says what to do rather than what went wrong, like that state does.
pub(crate) const ALL_DECKS_NEEDS_ONE_DECK: &str =
    "All daemons is selected, which is every daemon at once. Select a daemon to act on one.";

/// The applied selection — the deck in force AND the set the fleet observes, as
/// **one value under one lock** (PRD #742 M8).
///
/// # A process-global, deliberately
///
/// For the same reason `SESSION_BUILD_MISMATCH_ALLOWED` is one: every path that
/// names the deck — [`disconnected_snapshot`], the watcher's refresh, the
/// bootstrap's lazy-spawn guard — needs the answer, and most of them are not
/// handed `DesktopState`. Threading it would mean changing every one of those
/// signatures to carry a value that has exactly one writer.
///
/// # Why the two halves are one struct and not two locks
///
/// They were two `RwLock`s written in sequence by [`apply_settings_selection`],
/// and the comment on the second said the pair "can never describe different
/// saves" because there is one writer. That is true of **saves** and false of
/// **reads**: a reader scheduled between the two `write()` calls saw one new
/// value and one old one. [`observed_fleet`] is the one function that reads both
/// halves in a single call, so it is where a torn pair could be observed
/// outright; [`deck_is_observed`] and `ensure_snapshot_watchers` read the
/// observed set alone and could disagree with a `selected_deck()` taken beside
/// them by their own caller.
///
/// The direction that costs something is `endpoint_test::release_if_not_observed`
/// reading a pre-save observed set while a just-added deck's watcher already
/// holds a lease: the probe drops the map's handle, the watcher's own lease keeps
/// the child alive, and the next `establish()` opens a **second** `ssh` child
/// beside it — the defect PRD #742 M6's rename fixed, reached through the write
/// gap rather than through the wrong predicate. Neither the reviewer nor the
/// auditor who found this could convince themselves it was reachable; the gap is
/// two adjacent lock acquisitions with no `await` between them. It is closed by
/// construction anyway, because "two adjacent statements never interleave" is
/// the kind of invariant that stops being true two refactors later and fails
/// silently when it does.
///
/// # Why the halves are not derived from one another
///
/// Under [`crate::settings::Selection::All`] the resolved deck is the local one
/// and the observed set is the whole fleet, so a caller asking "is this deck one
/// of ours" cannot get the answer from the selection. Under every other
/// selection the set is exactly the one element `selected` holds, which is why
/// this could not be noticed before `All` existed.
#[derive(Debug, Clone)]
struct AppliedSelection {
    selected: SelectedDeck,
    /// The decks the app CONNECTS to — watchers, tunnels, handshakes.
    observed: Vec<Endpoint>,
    /// Bumped whenever a deck LEAVES [`Self::observed`] — the epoch a
    /// [`DeckScope`] captures and revalidates against.
    ///
    /// Held in here rather than in a [`crate::generation::Generation`] of its
    /// own precisely because of what this struct is for: a scope that read the
    /// set from one place and the epoch from another could straddle a write and
    /// hold a pair that never coexisted. One read answers both.
    ///
    /// **Only departures move it**, because only a departure can make an
    /// in-flight operation unwanted. A save that *adds* a deck leaves every
    /// existing scope valid, which is what keeps the common settings save from
    /// failing an unrelated attach.
    observed_generation: u64,
    /// The decks the app SHOWS but cannot connect to (PRD #742 M12). Held
    /// beside `observed` rather than folded into it because every reader of
    /// `observed` wants the connectable set and would spin a watcher against an
    /// endpoint that cannot exist; [`observed_fleet`] is the one reader that
    /// wants both, and it is the display set.
    unconfigured: Vec<crate::settings::UnconfiguredDeck>,
    /// Each connectable remote row's name in the shared deck list, by the
    /// identity of the endpoint it describes (issue #1426) — what
    /// [`deck_name`] reads. Only rows with a usable name are here.
    names: Vec<(dot_agent_deck::daemon_client::EndpointIdentity, String)>,
}

impl Default for AppliedSelection {
    /// Unset reads as the local deck alone — what every caller did before
    /// endpoints existed, what a test that never loads a document sees, and what
    /// `DesktopSettings::connectable_endpoints()` answers for a document with no
    /// `[endpoints]` section.
    fn default() -> Self {
        Self {
            selected: SelectedDeck::default(),
            observed: vec![crate::local_deck::local_endpoint()],
            unconfigured: Vec::new(),
            observed_generation: 0,
            names: Vec::new(),
        }
    }
}

/// The applied selection. Written by [`apply_settings_selection`] and nobody
/// else; read through [`applied_selection`] and nobody else.
///
/// The writer is called from the app's `setup` hook (where the settings document
/// is already being read for the zoom level) and from `desktop_set_settings`
/// after a successful save.
///
/// **PRD #742 M3 narrowed what the `selected` half answers.** It is still the one
/// deck the *deck screen* and its terminals talk to (DECISION 1 keeps that
/// single-deck), but it is no longer the deck a snapshot is stamped with — see
/// [`deck_path_text`] and [`selection_fields`], which take the endpoint they are
/// describing.
static APPLIED_SELECTION: std::sync::RwLock<Option<AppliedSelection>> =
    std::sync::RwLock::new(None);

/// PRD #2557: one deck's fleet views, as the webview reads them
/// (`fleet_views_list` and the `desktop://fleet-views` push). Everything is
/// the daemon's: the dispatchers it lists, each one's latest view exactly as
/// the dispatcher sent it, the deck's own facts for the references the view
/// names, and the controls the user pressed. The desktop decides nothing
/// about any of it (CLAUDE.md rule 18), but it admits only what the deck's
/// own rules allow ([`FleetViewsDto::admit`]): a daemon that is buggy, older
/// or hostile cannot hand the webview what the daemon itself would refuse.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetViewsDto {
    pub deck_id: String,
    pub dispatchers: Vec<FleetDispatcherDto>,
    /// The panes of the live agents that belong to no dispatcher.
    pub unowned_agents: Vec<String>,
    /// Issue #2616 (audit round 2, N1): the daemon process whose `Hello`
    /// answered on this listing's own connection, as [`DesktopAgent::incarnation`]
    /// is for an agent listing. The webview keys each dispatcher's message
    /// field by it and sends the message bound to it, so a restarted daemon
    /// that numbers another dispatcher with the same pane and agent id
    /// inherits no draft and is sent nothing. Absent from a daemon that names
    /// no process, whose messages are then refused.
    #[serde(skip_serializing_if = "Incarnation::is_unnamed")]
    pub incarnation: Incarnation,
    /// Issue #2620 (PR #2639 review): whether this deck's daemon advertises
    /// `typed-presses`, so a PromptButton press is typed into the
    /// dispatcher's input box (or handed to its integration) rather than
    /// posted to its inbox. Only then does the webview refuse a button whose
    /// text would start with `/`, `!` or `#`; against an older daemon the
    /// press goes the inbox way, framed as a message, as it did before.
    /// Absent (false) from an older daemon.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub typed_presses: bool,
}

/// PRD #2557: one dispatcher's row of a [`FleetViewsDto`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetDispatcherDto {
    pub dispatcher_pane_id: String,
    pub agent_id: String,
    pub name: String,
    pub status: String,
    pub view: Option<FleetViewSnapshotDto>,
    /// Why the desktop did not pass this dispatcher's view on: its messages
    /// fail the deck's own validator here, so `view` is `null`. Short and
    /// bounded; the webview shows it on the dispatcher's line.
    pub refused: Option<String>,
    /// The deck's facts for every DeckRef and AgentRef the view names, keyed
    /// by component id ([`fleet_checked_ref`]).
    pub checked_refs: std::collections::BTreeMap<String, serde_json::Value>,
    pub asked_at: Option<String>,
    pub not_answering: bool,
    pub deliveries: Vec<FleetDeliveryDto>,
}

/// PRD #2557: a stored view: its revision, when the deck accepted it, and the
/// A2UI messages exactly as the dispatcher sent them.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetViewSnapshotDto {
    pub revision: u64,
    /// The view's identity: a control names it, so a press acts only on
    /// the view it was made in.
    pub view_id: String,
    pub composed_at: String,
    pub messages: serde_json::Value,
}

/// PRD #2557: one control the user pressed, and where its text is now.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetDeliveryDto {
    pub request_id: String,
    pub source_component_id: String,
    pub text: String,
    pub sent_at: String,
    /// `queued`, `delivered`, `uncertain` or `not_delivered`.
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub message_id: String,
    /// The revision of the view the control was pressed in. A message from
    /// the "Message the dispatcher" field (issue #2616) has
    /// `sourceComponentId` [`dot_agent_deck::fleet_view_store::MESSAGE_SOURCE_ID`],
    /// which no component of a view may have, and the revision shown when it
    /// was sent.
    pub revision: u64,
    /// Issue #2620: how the press reached the dispatcher (`typed`, `native`
    /// or `inbox`); absent for a press made with an inbox verb.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    /// Issue #2620 (ruling 1): on the inbox route, why the press was not
    /// typed or handed to the dispatcher's integration
    /// (`integration_outdated`, `integration_not_connected`,
    /// `no_input_signal`, `screen_not_recognised`, `cannot_check_input`), as
    /// the daemon spells it. Issue #2736: `cannot_check_input` also rides
    /// beside the `typed` route while the deck is posting a typed press to
    /// the dispatcher's inbox because it could not check its input box. A
    /// word this build does not know reads `unknown`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inbox_reason: Option<String>,
    /// Issue #2620: the typed or native route's state (`waiting`, `typing`,
    /// `delivered`, `unconfirmed`, `failed`, `cancelled`), why it waits, and
    /// why it failed, as the daemon spells them. A word this build does not
    /// know reads `unknown`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub typed_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fail_reason: Option<String>,
    /// Issue #2620: exactly what is typed, or handed to the dispatcher's
    /// integration: the shown text and the line asking for an updated view.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub typed_text: Option<String>,
}

/// Issue #2620: a typed-delivery word as the daemon spells it on the wire
/// (`agent_busy`), or `unknown` for one an older build of this crate decoded
/// as unknown.
fn typed_word<T: Serialize>(value: &Option<T>) -> Option<String> {
    value.as_ref().map(|value| {
        serde_json::to_value(value)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_else(|| "unknown".to_string())
    })
}

/// Issue #2620 (review D1): [`TypedPressStatusDto::outcome`] when the deck
/// took the press: Check again settles it as sent.
pub const TYPED_STATUS_ACCEPTED: &str = "accepted";
/// The deck refused the press: nothing was sent.
pub const TYPED_STATUS_REFUSED: &str = "refused";
/// The deck holds no answer for the press: it never took it, or it no
/// longer remembers it, so whether it was sent cannot be told.
pub const TYPED_STATUS_UNKNOWN: &str = "unknown";
/// The deck restarted since the press: what it knew of it is gone.
pub const TYPED_STATUS_RESTARTED: &str = "restarted";
/// The deck's daemon cannot be asked about a press (it predates typed
/// presses).
pub const TYPED_STATUS_UNSUPPORTED: &str = "unsupported";

/// Issue #2620 (review D1): what Check again learned about one press, by
/// its request id, from a lookup that sends nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TypedPressStatusDto {
    /// One of the `TYPED_STATUS_*` words.
    pub outcome: String,
    /// The deck's reason for a refusal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The press's typed state now, as the daemon spells it, when the deck
    /// still holds its delivery.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub typed_state: Option<String>,
}

impl TypedPressStatusDto {
    /// An answer that is only its outcome.
    pub fn outcome(outcome: &str) -> Self {
        TypedPressStatusDto {
            outcome: outcome.to_string(),
            message: None,
            typed_state: None,
        }
    }

    /// The daemon's answer to `typed-press-status`.
    pub fn from_result(result: &dot_agent_deck::typed_delivery::TypedPressResult) -> Self {
        use dot_agent_deck::typed_delivery::{OUTCOME_ACCEPTED, OUTCOME_REFUSED};
        let outcome = match result.outcome.as_str() {
            OUTCOME_ACCEPTED => TYPED_STATUS_ACCEPTED,
            OUTCOME_REFUSED => TYPED_STATUS_REFUSED,
            _ => TYPED_STATUS_UNKNOWN,
        };
        TypedPressStatusDto {
            outcome: outcome.to_string(),
            message: (outcome == TYPED_STATUS_REFUSED)
                .then(|| result.message.clone().map(safe_message))
                .flatten(),
            typed_state: typed_word(&result.state),
        }
    }
}

/// PRD #2557: the daemon's answer to `request_fleet_view`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetViewRequestDto {
    pub asked: bool,
    pub asked_at: Option<String>,
}

/// A daemon timestamp as the RFC 3339 text its own serializer writes, so this
/// crate needs no date library of its own.
fn rfc3339<T: Serialize>(at: &T) -> String {
    serde_json::to_value(at)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_default()
}

/// PRD #2557 (review of 2026-11-28, round 6, B1/S1): the most dispatchers
/// one listing passes to the webview (`FLEET_LIMITS.dispatchers`).
const FLEET_MAX_DISPATCHERS: usize = 64;
/// The most agents with no dispatcher one listing names
/// (`FLEET_LIMITS.unownedAgents`).
const FLEET_MAX_UNOWNED_AGENTS: usize = 1000;
/// A view id's length: the daemon mints `<agent id>-<revision>-<16 hex>`.
const FLEET_MAX_VIEW_ID_CHARS: usize = 128;
/// A dispatcher's name, as the webview's `DISPLAY_LIMITS.name` draws it.
const FLEET_MAX_NAME_CHARS: usize = 128;
/// The refusal note on a dispatcher's line.
const FLEET_MAX_REFUSED_CHARS: usize = 300;
/// A delivery's `detail`, and any text inside a deck-checked fact.
const FLEET_MAX_FACT_TEXT_CHARS: usize = dot_agent_deck::fleet_view::MAX_TEXT_CHARS;
/// The items of a list inside a deck-checked fact (a reference's labels).
const FLEET_MAX_FACT_LIST: usize = 100;
/// The delivery states the daemon names; any other reads `unknown`.
const FLEET_DELIVERY_STATES: &[&str] = &["queued", "delivered", "uncertain", "not_delivered"];

/// `text` cut to `max` characters, the last of them `…` when it was cut.
fn fleet_clamp(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max).collect();
    if chars.next().is_none() {
        return head;
    }
    let mut cut: String = head.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// A daemon id the webview keys rows by or sends back: 1 to `max` letters,
/// digits, `-`, `_`, `.` or `:` — the request-id rule the daemon applies to
/// a control's `request_id`.
fn fleet_token(id: &str, max: usize) -> bool {
    !id.is_empty()
        && id.len() <= max
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

/// The inbox message id a daemon answers a Fleet control press with, as the
/// webview receives it: the same rule a delivery's `message_id` meets in
/// [`FleetViewsDto::admit`], and empty otherwise, so a reply from a daemon
/// that let a 2 MiB id through costs the webview nothing (round 9 of the
/// 2026-11-28 review, N2).
pub(crate) fn fleet_reply_message_id(id: String) -> String {
    if fleet_token(&id, dot_agent_deck::fleet_view_store::MAX_REQUEST_ID_BYTES) {
        id
    } else {
        String::new()
    }
}

/// Every string in `value` cut to [`FLEET_MAX_FACT_TEXT_CHARS`], every list
/// to [`FLEET_MAX_FACT_LIST`] items, every object to as many keys; nested no
/// deeper than a checked fact is.
fn fleet_bound_fact(value: serde_json::Value, depth: usize) -> serde_json::Value {
    use serde_json::Value;
    if depth > 6 {
        return Value::Null;
    }
    match value {
        Value::String(text) => Value::String(fleet_clamp(&text, FLEET_MAX_FACT_TEXT_CHARS)),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .take(FLEET_MAX_FACT_LIST)
                .map(|item| fleet_bound_fact(item, depth + 1))
                .collect(),
        ),
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .take(FLEET_MAX_FACT_LIST)
                .map(|(key, item)| {
                    (
                        fleet_clamp(&key, dot_agent_deck::fleet_view::MAX_ID_CHARS),
                        fleet_bound_fact(item, depth + 1),
                    )
                })
                .collect(),
        ),
        other => other,
    }
}

/// Issue #2616: the component type the desktop puts in place of a component
/// its own catalog does not know. It is the deck's own, not the view's: it
/// carries no property of the view but its id (and `weight`), and the
/// webview draws it as [`FLEET_PLACEHOLDER_TEXT`] and nothing else.
pub(crate) const FLEET_PLACEHOLDER_COMPONENT: &str = "NeedsNewerApp";
/// What the placeholder says, and what it is validated as.
pub(crate) const FLEET_PLACEHOLDER_TEXT: &str = "This part needs a newer version of the app.";

/// What [`fleet_tolerate`] made of a view.
#[derive(Debug, Clone, PartialEq)]
struct FleetTolerated {
    /// The messages the webview gets.
    shown: serde_json::Value,
    /// The same messages with every placeholder written as the `Text` it
    /// draws, for the deck's validator; `None` when `shown` holds no
    /// placeholder, and so is itself what is validated.
    checked: Option<serde_json::Value>,
}

/// Issue #2616: a view composed against a newer catalog than this app's,
/// made into one this app's catalog describes, before the deck's validator
/// checks it ([`fleet_view_refusal`]):
///
/// - a property a known component does not take is dropped, not refused;
/// - a component of a type this catalog does not know becomes a
///   [`FLEET_PLACEHOLDER_COMPONENT`] keeping only its id and `weight`, and
///   what only it reached (its children, and their data-model values) is
///   left out, since this app cannot know which of its properties named
///   children.
///
/// Everything else passes through unchanged, so a required property a known
/// component lacks, or a value of the wrong type, is still refused, and the
/// result is drawn only if the validator accepts it: nothing outside this
/// app's catalog is drawn.
fn fleet_tolerate(messages: serde_json::Value) -> FleetTolerated {
    use dot_agent_deck::fleet_view::{COMPOSED_AT_PATH, component};
    use serde_json::{Map, Value};
    let Value::Array(mut list) = messages else {
        return FleetTolerated {
            shown: messages,
            checked: None,
        };
    };
    let mut placeheld = false;
    for message in &mut list {
        let Some(Value::Array(components)) = message
            .get_mut("updateComponents")
            .and_then(|body| body.get_mut("components"))
        else {
            continue;
        };
        for item in components.iter_mut() {
            let Value::Object(fields) = item else {
                continue;
            };
            let Some(kind) = fields.get("component").and_then(Value::as_str) else {
                continue;
            };
            match component(kind) {
                Some(def) => {
                    fields.retain(|name, _| name == "id" || name == "component" || def.takes(name))
                }
                None => {
                    let Some(Value::String(id)) = fields.get("id") else {
                        continue;
                    };
                    let mut placeholder = Map::new();
                    placeholder.insert("id".into(), Value::String(id.clone()));
                    placeholder.insert(
                        "component".into(),
                        Value::String(FLEET_PLACEHOLDER_COMPONENT.into()),
                    );
                    if let Some(weight) = fields.get("weight").filter(|w| w.is_number()) {
                        placeholder.insert("weight".into(), weight.clone());
                    }
                    placeheld = true;
                    *fields = placeholder;
                }
            }
        }
    }
    if !placeheld {
        return FleetTolerated {
            shown: Value::Array(list),
            checked: None,
        };
    }
    // What is still reachable from `root` once the placeholders hold no
    // children, and the data-model paths its inputs bind.
    let mut children: std::collections::HashMap<String, Vec<String>> = Default::default();
    let mut paths: std::collections::HashMap<String, Vec<String>> = Default::default();
    for message in &list {
        let Some(Value::Array(components)) = message
            .get("updateComponents")
            .and_then(|body| body.get("components"))
        else {
            continue;
        };
        for fields in components.iter().filter_map(Value::as_object) {
            let (Some(id), Some(def)) = (
                fields.get("id").and_then(Value::as_str),
                fields
                    .get("component")
                    .and_then(Value::as_str)
                    .and_then(component),
            ) else {
                continue;
            };
            children
                .entry(id.to_string())
                .or_default()
                .extend(def.child_ids(fields).into_iter().map(str::to_string));
            for (name, value) in fields {
                if def.is_path_prop(name)
                    && let Some(path) = value.as_str()
                {
                    paths
                        .entry(id.to_string())
                        .or_default()
                        .push(path.to_string());
                }
            }
        }
    }
    let mut reached = std::collections::HashSet::new();
    let mut queue = vec!["root".to_string()];
    while let Some(id) = queue.pop() {
        if reached.insert(id.clone())
            && let Some(kids) = children.get(&id)
        {
            queue.extend(kids.iter().cloned());
        }
    }
    let mut bound: std::collections::HashSet<String> = reached
        .iter()
        .filter_map(|id| paths.get(id))
        .flatten()
        .cloned()
        .collect();
    bound.insert(COMPOSED_AT_PATH.to_string());
    list.retain_mut(|message| {
        if let Some(Value::Array(components)) = message
            .get_mut("updateComponents")
            .and_then(|body| body.get_mut("components"))
        {
            components.retain(|item| {
                item.get("id")
                    .and_then(Value::as_str)
                    .is_none_or(|id| reached.contains(id))
            });
        }
        match message
            .get("updateDataModel")
            .and_then(|body| body.get("path"))
            .and_then(Value::as_str)
        {
            Some(path) => bound.contains(path),
            None => true,
        }
    });
    let shown = Value::Array(list);
    let mut checked = shown.clone();
    if let Value::Array(list) = &mut checked {
        for message in list {
            let Some(Value::Array(components)) = message
                .get_mut("updateComponents")
                .and_then(|body| body.get_mut("components"))
            else {
                continue;
            };
            for item in components.iter_mut() {
                if let Value::Object(fields) = item
                    && fields.get("component").and_then(Value::as_str)
                        == Some(FLEET_PLACEHOLDER_COMPONENT)
                {
                    fields.insert("component".into(), Value::String("Text".into()));
                    fields.insert("text".into(), Value::String(FLEET_PLACEHOLDER_TEXT.into()));
                }
            }
        }
    }
    FleetTolerated {
        shown,
        checked: Some(checked),
    }
}

/// A writer that holds at most `cap` bytes and fails past them, so a view
/// that cannot be a valid one costs no more than the bound to find out.
struct CappedBytes {
    bytes: Vec<u8>,
    cap: usize,
}

impl std::io::Write for CappedBytes {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.bytes.len() + buf.len() > self.cap {
            return Err(std::io::Error::other("past the view bound"));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Why `messages` is not a view the deck accepts, by the deck's own
/// validator ([`dot_agent_deck::fleet_view::validate_view`]): the first
/// reason, bounded; `None` when it passes.
fn fleet_view_refusal(messages: &serde_json::Value) -> Option<String> {
    use dot_agent_deck::fleet_view::{MAX_VIEW_BYTES, validate_view};
    let mut bytes = CappedBytes {
        bytes: Vec::new(),
        cap: MAX_VIEW_BYTES,
    };
    if serde_json::to_writer(&mut bytes, messages).is_err() {
        return Some(format!(
            "the view is larger than {} KiB",
            MAX_VIEW_BYTES / 1024
        ));
    }
    match validate_view(&bytes.bytes) {
        Ok(_) => None,
        Err(refusals) => Some(fleet_clamp(
            &refusals
                .first()
                .map(ToString::to_string)
                .unwrap_or_else(|| "it is not a view the deck accepts".into()),
            FLEET_MAX_REFUSED_CHARS,
        )),
    }
}

impl FleetViewsDto {
    pub(crate) fn new(
        endpoint: &Endpoint,
        list: dot_agent_deck::fleet_view_store::FleetViewList,
        incarnation: Incarnation,
        typed_presses: bool,
    ) -> Self {
        Self {
            incarnation,
            typed_presses,
            ..Self::admit(deck_wire_id(endpoint), list)
        }
    }

    /// PRD #2557 (review of 2026-11-28, round 6, B1/S1): the one boundary a
    /// listing crosses into the webview. Each view is checked again by the
    /// daemon's own validator and passed on only when it passes; every other
    /// string is held to the bound the daemon mints or stores it within, or
    /// mapped to a known word. A dispatcher or delivery whose identity is
    /// not one the deck mints is left out, since the webview keys and sends
    /// by it.
    pub(crate) fn admit(
        deck_id: String,
        list: dot_agent_deck::fleet_view_store::FleetViewList,
    ) -> Self {
        Self {
            deck_id,
            dispatchers: list
                .dispatchers
                .into_iter()
                .filter_map(FleetDispatcherDto::admit)
                .take(FLEET_MAX_DISPATCHERS)
                .collect(),
            unowned_agents: list
                .unowned_agents
                .into_iter()
                .filter(|pane| dot_agent_deck::agent_pty::is_valid_pane_id_env(pane))
                .take(FLEET_MAX_UNOWNED_AGENTS)
                .collect(),
            incarnation: Incarnation::UNNAMED,
            typed_presses: false,
        }
    }
}

impl FleetDispatcherDto {
    /// One dispatcher's row as [`FleetViewsDto::admit`] passes it on, or
    /// `None` when its pane or agent id is not one the deck mints.
    fn admit(row: dot_agent_deck::fleet_view_store::FleetDispatcher) -> Option<Self> {
        use dot_agent_deck::fleet_view::{MAX_COMPONENTS, MAX_SENT_TEXT_CHARS, valid_id};
        use dot_agent_deck::fleet_view_store::{MAX_DELIVERIES, MAX_REQUEST_ID_BYTES};
        if !dot_agent_deck::agent_pty::is_valid_pane_id_env(&row.dispatcher_pane_id)
            || !fleet_token(&row.agent_id, MAX_REQUEST_ID_BYTES)
        {
            return None;
        }
        let (view, refused) = match row.view {
            None => (None, None),
            Some(view) if !fleet_token(&view.view_id, FLEET_MAX_VIEW_ID_CHARS) => (
                None,
                Some("its identity is not one the deck gives a view".to_string()),
            ),
            Some(view) => {
                let tolerated = fleet_tolerate(view.messages);
                match fleet_view_refusal(tolerated.checked.as_ref().unwrap_or(&tolerated.shown)) {
                    Some(reason) => (None, Some(reason)),
                    None => (
                        Some(FleetViewSnapshotDto {
                            revision: view.revision,
                            view_id: view.view_id,
                            composed_at: rfc3339(&view.composed_at),
                            messages: tolerated.shown,
                        }),
                        None,
                    ),
                }
            }
        };
        let checked_refs = if view.is_some() {
            row.checked_refs
                .into_iter()
                .filter(|(id, _)| valid_id(id))
                .take(MAX_COMPONENTS)
                .map(|(id, fact)| (id, fleet_bound_fact(fleet_checked_ref(fact), 0)))
                .collect()
        } else {
            std::collections::BTreeMap::new()
        };
        let skip = row.deliveries.len().saturating_sub(MAX_DELIVERIES);
        Some(Self {
            dispatcher_pane_id: row.dispatcher_pane_id,
            agent_id: row.agent_id,
            name: fleet_clamp(&row.name, FLEET_MAX_NAME_CHARS),
            status: if dot_agent_deck::agent_cards::status_severity(&row.status) < 10 {
                row.status
            } else {
                "unknown".to_string()
            },
            view,
            refused,
            checked_refs,
            asked_at: row.asked_at.as_ref().map(rfc3339),
            not_answering: row.not_answering,
            deliveries: row
                .deliveries
                .into_iter()
                .skip(skip)
                .filter(|delivery| {
                    fleet_token(&delivery.request_id, MAX_REQUEST_ID_BYTES)
                        && valid_id(&delivery.source_component_id)
                })
                .map(|delivery| FleetDeliveryDto {
                    request_id: delivery.request_id,
                    source_component_id: delivery.source_component_id,
                    text: fleet_clamp(&delivery.text, MAX_SENT_TEXT_CHARS),
                    sent_at: rfc3339(&delivery.sent_at),
                    state: if FLEET_DELIVERY_STATES.contains(&delivery.state.as_str()) {
                        delivery.state
                    } else {
                        "unknown".to_string()
                    },
                    detail: delivery
                        .detail
                        .map(|detail| fleet_clamp(&detail, FLEET_MAX_FACT_TEXT_CHARS)),
                    message_id: if fleet_token(&delivery.message_id, MAX_REQUEST_ID_BYTES) {
                        delivery.message_id
                    } else {
                        String::new()
                    },
                    revision: delivery.revision,
                    route: typed_word(&delivery.typed.route),
                    inbox_reason: typed_word(&delivery.typed.inbox_reason),
                    typed_state: typed_word(&delivery.typed.typed_state),
                    wait_reason: typed_word(&delivery.typed.wait_reason),
                    fail_reason: typed_word(&delivery.typed.fail_reason),
                    typed_text: delivery
                        .typed
                        .typed_text
                        .as_deref()
                        .map(|text| fleet_clamp(text, MAX_SENT_TEXT_CHARS + 200)),
                })
                .collect(),
        })
    }
}

impl From<dot_agent_deck::fleet_view_store::FleetViewRequestResult> for FleetViewRequestDto {
    fn from(answer: dot_agent_deck::fleet_view_store::FleetViewRequestResult) -> Self {
        Self {
            asked: answer.asked,
            asked_at: answer.asked_at.as_ref().map(rfc3339),
        }
    }
}

/// PRD #2557: one deck-checked fact as the webview reads it, from the
/// daemon's tagged `{type: reference | main_ci | agent, …}`:
///
/// - a pull request or issue: `{kind, repo, number, url, claim, result}`,
///   `result` being `{status: "checked", state, verdict, review, ci, title,
///   checkedAt, stale, labels, mergeState}`, `{status: "pending"}` or
///   `{status: "unavailable", reason, detail}`. A pull request's labels and
///   an issue's arrive in one `labels` list.
/// - `main`'s CI: `{kind: "main_ci", repo, result}`, `result` being
///   `{status: "checked", state, branch, commit, url, checkedAt, stale}` or
///   pending or unavailable as above.
/// - an agent: `{kind: "agent", agent, paneId, agentId, status}`.
///
/// A result this build does not know reads `{status: "unknown"}`.
pub(crate) fn fleet_checked_ref(
    fact: dot_agent_deck::fleet_view_store::FleetCheckedRef,
) -> serde_json::Value {
    use dot_agent_deck::agent_cards::CheckResult;
    use dot_agent_deck::fleet_view_store::FleetCheckedRef;
    use dot_agent_deck::pull_request_info::MainCiResult;
    use serde_json::json;
    let unavailable = |reason: String, detail: Option<String>| json!({ "status": "unavailable", "reason": reason, "detail": detail });
    match fact {
        FleetCheckedRef::Reference(reference) => {
            let result = match reference.result {
                CheckResult::Pending => json!({ "status": "pending" }),
                CheckResult::Checked {
                    state,
                    ci,
                    review,
                    title,
                    checked_at,
                    stale,
                    labels,
                    merge_state,
                    verdict,
                    pull_request_labels,
                } => json!({
                    "status": "checked",
                    "state": state,
                    "ci": ci,
                    "review": review,
                    "title": title,
                    "checkedAt": rfc3339(&checked_at),
                    "stale": stale,
                    "labels": labels.into_iter().chain(pull_request_labels).collect::<Vec<_>>(),
                    "mergeState": merge_state,
                    "verdict": verdict,
                }),
                CheckResult::Unavailable { reason, detail } => unavailable(reason, detail),
                CheckResult::Unknown => json!({ "status": "unknown" }),
            };
            json!({
                "kind": reference.kind,
                "repo": reference.repo,
                "number": reference.number,
                "url": reference.url,
                "claim": reference.claim,
                "result": result,
            })
        }
        FleetCheckedRef::MainCi { repo, result } => {
            let result = match result {
                MainCiResult::Pending => json!({ "status": "pending" }),
                MainCiResult::Checked {
                    branch,
                    commit,
                    state,
                    url,
                    committed_at,
                    checked_at,
                    stale,
                } => json!({
                    "status": "checked",
                    "branch": branch,
                    "commit": commit,
                    "state": state,
                    "url": url,
                    "committedAt": committed_at.as_ref().map(rfc3339),
                    "checkedAt": rfc3339(&checked_at),
                    "stale": stale,
                }),
                MainCiResult::Unavailable { reason, detail } => unavailable(reason, detail),
                MainCiResult::Unknown => json!({ "status": "unknown" }),
            };
            json!({ "kind": "main_ci", "repo": repo, "result": result })
        }
        FleetCheckedRef::Agent {
            agent,
            pane_id,
            agent_id,
            status,
        } => json!({
            "kind": "agent",
            "agent": agent,
            "paneId": pane_id,
            "agentId": agent_id,
            "status": status,
        }),
    }
}

/// Serializes the TESTS that write [`APPLIED_SELECTION`], or read it back and
/// depend on the answer, wherever they live.
///
/// [`apply_settings_selection`] is a process-global write, so a test that makes
/// one and asserts on what it reads back needs every other test's write to be
/// outside its own window. So does a test that only publishes a terminal
/// session: [`DeckScope::revalidate`] refuses a publish when the observed
/// generation moved, and a sibling's write moves it. Under nextest each test
/// owns its process and this is always free; under a plain `cargo test` the
/// crate's tests are threads in one process and this is the only thing keeping
/// those writes out of each other's windows.
///
/// It lives here rather than in [`tests`] because the writers do not: issue
/// #1078 found eight tests across `endpoint_test::tests` and `lib::tests`
/// writing the global without it, six of them by way of
/// `lib::retarget_selection`, and then the `terminal::tests` that write or
/// revalidate against it.
///
/// **It is one of three process-globals `cargo test --lib` raced on**, and it
/// is the only one a lock serialises. The other two are removed rather than
/// locked: the local deck's address, which tests move with
/// [`crate::local_deck`]'s per-thread seam instead of the process-wide
/// `DOT_AGENT_DECK_ATTACH_SOCKET` that every production read resolved; and the
/// process umask, which the tests that run a real attach server no longer flip
/// (`crate::test_listener`).
///
/// **Async-aware on purpose**: most of the writers are `#[tokio::test]`s that hold the
/// selection across an `.await`, and a `std::sync::MutexGuard` doing that is
/// `clippy::await_holding_lock` — an error under the workspace's `-D warnings`.
/// It also has no poisoning, so a test that panics mid-selection releases the
/// lock rather than turning its own failure into one in every sibling.
///
/// So take it with `.lock().await` from an async test and `blocking_lock()`
/// from a synchronous one — the latter panics in an async context.
#[cfg(test)]
pub(crate) static SELECTION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The applied selection, as **one** read.
///
/// Every caller goes through here rather than reaching for a half, which is the
/// whole of what [`AppliedSelection`] is for: two calls are two reads and can
/// straddle a write, and a caller that needs both halves to agree — every caller
/// that needs either — would be back where M8 found it.
fn applied_selection() -> AppliedSelection {
    APPLIED_SELECTION
        .read()
        .ok()
        .and_then(|slot| slot.clone())
        .unwrap_or_default()
}

/// Apply a settings document's selection. Returns the deck now in force.
///
/// The fallback is rendered here rather than stored as a type because the only
/// consumer is a sentence on screen, and `SelectionFallback: Display` already
/// writes it.
///
/// PRD #742 M3: this also applies the document's **observed set**. The two are
/// applied together on purpose — a probe that asked one and a watcher that asked
/// the other could otherwise disagree about whether a deck is in the fleet, and
/// disagreeing is precisely how a live transport gets released out from under a
/// watcher holding a lease on it (see `endpoint_test::release_if_not_observed`).
/// **PRD #742 M8 made "together" mean one write of one value** rather than two
/// writes a reader could land between; see [`AppliedSelection`].
pub(crate) fn apply_settings_selection(
    settings: &crate::settings::DesktopSettings,
) -> SelectedDeck {
    let resolved = settings.resolve_endpoint();
    let deck = SelectedDeck {
        endpoint: resolved.endpoint,
        fallback: resolved
            .fallback
            .map(|fallback| safe_display_text(fallback.to_string())),
        all_decks: settings.selects_all_decks(),
    };
    let observed = settings.connectable_endpoints();
    if let Ok(mut slot) = APPLIED_SELECTION.write() {
        // The previous value is read **under the write lock**, so the compare
        // and the bump are one critical section. Reading it through
        // `applied_selection()` first would let two concurrent saves both see
        // epoch G and both write G+1 while describing different fleets, and a
        // scope captured at that G+1 would then revalidate against the other
        // save's — the one case where a monotonic counter can repeat a value
        // that means two things.
        let previous = slot.clone().unwrap_or_default();
        let departed = previous.observed.iter().any(|before| {
            let key = before.identity();
            !observed.iter().any(|kept| kept.identity() == key)
        });
        *slot = Some(AppliedSelection {
            selected: deck.clone(),
            observed,
            unconfigured: settings.unconfigured_decks(),
            observed_generation: previous.observed_generation + u64::from(departed),
            names: deck_names(settings),
        });
    }
    deck
}

/// The deck **one operation** acts on, captured once before its first await.
///
/// # The defect class this exists to close
///
/// The applied selection is mutable process state, so reading it is a question
/// about *now* — and an operation that reads it twice with an await in between
/// asks that question twice and can get two answers. Three instances shipped,
/// all with the same shape and none of them noticed by three security audits
/// aimed at the subject matter rather than at the shape:
///
/// - `DesktopAction::StopAgent` read [`selected_endpoint`] before
///   `DaemonLinks::trusted` and **again** after `stop_agent(…).await` returned,
///   using the second read to pick which deck's session to detach. Move the
///   selection while the request is in flight and the daemon stops deck A's
///   `planner` while the cleanup detaches deck **B's** same-id session. Agent
///   ids are per-daemon monotonic integers, so the collision is the ordinary
///   case rather than a contrived one.
/// - `crate::terminal::attach` validated its `deck_id` against
///   [`observed_decks`], then waited for a process-wide gate and performed the
///   handshake and stream attach with no further check — so an attach queued
///   behind a slower one could publish a session for a deck the user removed
///   while it waited.
/// - `crate::daemon_bridge::bootstrap` read the selection three times across
///   two awaits: once for the snapshot that decides whether to lazy-spawn, once
///   for the address to spawn at, and once for the snapshot it answers with.
///
/// # The mechanism
///
/// An operation captures a scope **once**, before its first await, and every
/// later step — including cleanup after an await — reads [`Self::endpoint`] or
/// [`Self::identity`] and never the applied selection again. Where the
/// operation also *publishes* something durable, it calls [`Self::revalidate`]
/// at the publication point.
///
/// This is deliberately the same answer [`crate::generation`] gives for
/// `DaemonLinks` and `EndpointTunnels`, one layer up: that module guards a
/// *cache entry* against a teardown, and this guards an *operation's notion of
/// which deck it is* against the selection moving underneath it.
///
/// # What it does not do
///
/// It cannot stop a function from capturing two scopes, and nothing here is
/// compiler-enforced. What it buys is that the captured value and the live
/// value are different expressions — `scope.endpoint()` versus
/// `selected_endpoint()` — so mixing them is visible at the call site instead
/// of reading like one idea. `crate::selection_capture` pins the count of raw
/// reads so a new one has to be added deliberately.
#[derive(Debug, Clone)]
pub(crate) struct DeckScope {
    endpoint: Endpoint,
    /// [`AppliedSelection::observed_generation`] as it stood at capture.
    observed_generation: u64,
}

impl DeckScope {
    /// The selected deck, captured for this operation.
    ///
    /// The selected deck is **not** necessarily in the observed set — see
    /// [`observed_fleet`], which prepends it for exactly that reason — so this
    /// makes no membership claim. [`Self::revalidate`] is still meaningful for
    /// it, because what that asks is whether the fleet moved, not whether this
    /// deck was ever in it.
    pub(crate) fn selected() -> Self {
        let applied = applied_selection();
        Self {
            endpoint: applied.selected.endpoint,
            observed_generation: applied.observed_generation,
        }
    }

    /// The selected deck, captured for an operation that acts on **one** deck
    /// and has no deck of its own to name — or a refusal under **All Decks**.
    ///
    /// [`Self::selected`] answers All Decks with the local deck, which is right
    /// for the plumbing that needs an endpoint and wrong for an operation: a
    /// project listing, a workflow launch or a keystroke sent there would land
    /// on this machine's deck because the user chose *every* deck (#1083). So
    /// this refuses with [`ALL_DECKS_NEEDS_ONE_DECK`] instead, before any deck
    /// is contacted. ONE read, so the flag and the endpoint describe the same
    /// applied selection.
    pub(crate) fn one_selected() -> Result<Self, String> {
        let applied = applied_selection();
        if applied.selected.all_decks {
            return Err(ALL_DECKS_NEEDS_ONE_DECK.to_string());
        }
        Ok(Self {
            endpoint: applied.selected.endpoint,
            observed_generation: applied.observed_generation,
        })
    }

    /// The deck one wire id names, or the selected deck when the caller named
    /// none.
    ///
    /// # Why this is not `trusted_daemon`
    ///
    /// `crate::daemon_bridge::trusted_daemon` resolves [`selected_endpoint`] —
    /// the applied selection, read at the instant the call runs. Every terminal
    /// verb went through it, so an attach declared for an agent on build-box
    /// reached whatever deck happened to be selected when the command was
    /// dispatched, and agent ids are per-daemon monotonic integers: it found a
    /// `planner` there and streamed it. That is issue
    /// [#1116](https://github.com/vfarcic/dot-agent-deck/issues/1116)'s whole
    /// shape at the one layer where it decides which machine the bytes come
    /// from.
    ///
    /// # The resolution is against the OBSERVED set, and that is a security
    /// boundary rather than a lookup detail
    ///
    /// A deck id from the webview is untrusted input. Matching it against the
    /// observed set means the only endpoints reachable are the ones the applied
    /// settings document already tells this app to connect to, so a malformed
    /// or stale id yields a refusal rather than a connection: there is no path
    /// here by which a value from the webview becomes an address.
    ///
    /// `None` keeps the previous behaviour for a caller that names no deck.
    /// No production webview path sends one — the webview's own attach always
    /// names the deck it is attaching to — but callers in this tree do:
    /// `DesktopAction::AttachTerminal` is the legacy declarative attach path
    /// and passes `None`, for which it legitimately means "the selected
    /// deck". That action is not reachable from the frontend today, which
    /// defines the variant in its action union and dispatches it from
    /// nowhere. `Option` is kept because the parameter is optional on the IPC
    /// boundary, so absence must mean something defined rather than an error
    /// the user cannot act on.
    pub(crate) fn resolve(deck_id: Option<&str>) -> Result<Self, String> {
        // ONE read, so the endpoint and the epoch describe the same fleet.
        let applied = applied_selection();
        let Some(deck_id) = deck_id else {
            return Ok(Self {
                endpoint: applied.selected.endpoint,
                observed_generation: applied.observed_generation,
            });
        };
        let endpoint = applied
            .observed
            .into_iter()
            .find(|endpoint| deck_wire_id(endpoint) == deck_id)
            .ok_or_else(|| {
                format!(
                    "that daemon is not one this app is observing: {}",
                    safe_message(deck_id)
                )
            })?;
        Ok(Self {
            endpoint,
            observed_generation: applied.observed_generation,
        })
    }

    /// The deck this operation acts on. Every step after the capture reads this
    /// rather than the applied selection.
    pub(crate) fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// [`Self::endpoint`]'s key — what both `DaemonLinks` and `EndpointTunnels`
    /// are indexed by, and what a session records.
    pub(crate) fn identity(&self) -> dot_agent_deck::daemon_client::EndpointIdentity {
        self.endpoint.identity()
    }

    /// Is this scope still the fleet's, or did a deck leave while the operation
    /// was in flight?
    ///
    /// Called at the point an operation publishes something that outlives it —
    /// a terminal session, a lease, a watcher. An operation with nothing to
    /// publish (a one-shot daemon request whose only later step is cleanup on
    /// its *own* captured deck) does not need it: capturing once is already
    /// enough for that shape.
    ///
    /// # ONE check, and it is the epoch rather than membership
    ///
    /// Membership answers "is that deck there **now**", which a deck that left
    /// and came back passes — and a returning deck's link and transport are
    /// from a later epoch than the one this operation established against, so
    /// publishing into it would install a session over a tunnel the teardown
    /// already released. The epoch distinguishes the two and membership cannot,
    /// which is why membership below only picks the wording.
    ///
    /// # It is conservative, and here is the cost
    ///
    /// The epoch does not say *which* deck departed, so removing deck E refuses
    /// an in-flight attach on unrelated deck D. That costs one refused attach
    /// on a settings save that happened to land inside one, which the webview
    /// recovers from by attaching again; the precise answer would need per-deck
    /// departure history, and a removal is a deliberate, rare user act. This is
    /// the same trade [`crate::generation`]'s module docs take for the same
    /// reason.
    pub(crate) fn revalidate(&self) -> Result<(), String> {
        let applied = applied_selection();
        if applied.observed_generation == self.observed_generation {
            return Ok(());
        }
        let key = self.endpoint.identity();
        let still_observed = applied
            .observed
            .iter()
            .any(|observed| observed.identity() == key);
        let deck = safe_display_text(self.endpoint.describe());
        Err(if still_observed {
            format!(
                "the fleet changed while this operation was in flight, so nothing was published for {deck}"
            )
        } else {
            format!("that daemon left the fleet while this operation was in flight: {deck}")
        })
    }

    /// Whether THIS deck is still in the fleet — membership, not the fleet's
    /// epoch that [`Self::revalidate`] compares (issue #1994, PR #2322 review).
    ///
    /// For an operation whose result is still right as long as its own deck is
    /// observed, whatever else the fleet did meanwhile: a Reconnect's snapshot
    /// describes this deck alone, so another deck leaving says nothing against
    /// it, and refusing on the epoch would fail a healthy deck for it. A fresh
    /// read on purpose — the question is about the present.
    pub(crate) fn still_in_fleet(&self) -> Result<(), String> {
        if deck_is_observed(&self.endpoint) {
            return Ok(());
        }
        Err(format!(
            "that daemon left the fleet while this operation was in flight: {}",
            safe_display_text(self.endpoint.describe())
        ))
    }

    /// A scope over `endpoint` captured **now**, for a test pinning something
    /// other than this boundary.
    ///
    /// It revalidates for as long as no deck leaves the observed set after it
    /// is taken, which is what a test about (say) registry eviction wants: the
    /// boundary stays armed rather than being stubbed out, and it simply has
    /// nothing to object to. A test about the boundary itself captures one of
    /// these and *then* moves the fleet.
    #[cfg(test)]
    pub(crate) fn capturing(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            observed_generation: applied_selection().observed_generation,
        }
    }
}

/// Every deck the app CONNECTS to under the applied document (PRD #742 M3).
///
/// One element for every selection but [`crate::settings::Selection::All`], and
/// for that one the local deck followed by every configured row that has
/// somewhere to connect to — [`crate::settings::EndpointSettings::connectable_endpoints`]
/// is where that judgement is made and this only stores its answer.
///
/// **Not the fleet the screen shows.** A configured row with no socket path is
/// deliberately absent here and present in [`observed_fleet`]; see
/// [`unconfigured_decks`] for the other half and why the two are separate.
///
/// **Also a read of MUTABLE state.** A caller resolving one deck out of this
/// set for an operation wants [`DeckScope::resolve`], which takes the set and
/// the epoch in one read so the pair cannot straddle a save.
pub(crate) fn observed_decks() -> Vec<Endpoint> {
    applied_selection().observed
}

/// Every configured deck the app cannot connect to under the applied document
/// (PRD #742 M12) — a row whose socket path is not filled in yet.
pub(crate) fn unconfigured_decks() -> Vec<crate::settings::UnconfiguredDeck> {
    applied_selection().unconfigured
}

/// Is `endpoint` one of the decks the fleet observes?
///
/// Compared by [`EndpointIdentity`] — the key both `DaemonLinks` and
/// `EndpointTunnels` are indexed by — and never by `describe()`, which omits the
/// remote socket path, the identity file and the jump host. PRD #741's Greptile
/// P1 is the reason: two decks differing only in one of those three read as one
/// deck under a display string, and here that would answer "yes, we observe it"
/// for a deck nothing is watching.
pub(crate) fn deck_is_observed(endpoint: &Endpoint) -> bool {
    let key = endpoint.identity();
    applied_selection()
        .observed
        .iter()
        .any(|observed| observed.identity() == key)
}

/// The selected deck, with whatever fallback reason came with it.
pub(crate) fn selected_deck() -> SelectedDeck {
    applied_selection().selected
}

/// The deck this app is talking to (PRD #741 M2, selected since M7).
///
/// A function rather than a constant so the selection has exactly one source,
/// and so the call sites that must refuse a remote deck — the Stop and Replace
/// actions — are written against an [`Endpoint`] rather than against a path.
///
/// **This is a read of MUTABLE state, so it answers "now" and not "the deck my
/// operation is about".** An operation that keeps using the deck after an await
/// — cleanup included — captures a [`DeckScope`] instead; see that type for the
/// three shipped defects that are all this function called twice.
pub(crate) fn selected_endpoint() -> Endpoint {
    selected_deck().endpoint
}

/// How **this** deck is named in the connection banner. For a local deck that is
/// its socket path, which is exactly what this reported before the endpoint type
/// existed; for a remote one it is `user@host` (with the port when it is not 22),
/// derived by `RemoteEndpoint::describe` from validated fields.
///
/// **It takes the deck it is naming (PRD #742 M3).** It read the process-global
/// selection until then, which was invisible while there was one deck and is the
/// whole of items 8 and 9: `snapshot_with` already took the endpoint as a
/// parameter and this dropped it at the one place the identity is stamped, so
/// every deck in a fleet came back under the selected deck's name and the
/// frontend's `(daemonId, agentId)` composite key — `daemonId` is derived from
/// this string at `desktop/src/lib/bridge.ts` — collapsed two fleets into one.
///
/// Scrubbed through [`safe_display_text`] rather than [`safe_message`]. Every
/// byte of a stored endpoint came through an ASCII charset that excludes the
/// bidi codepoints, so today this cannot change the output — the seam is here
/// because the *next* thing rendered on this line may not have that property,
/// and a footer that strips only category `Cc` is a footer a reordering
/// character walks through.
pub(crate) fn deck_path_text(endpoint: &Endpoint) -> String {
    safe_display_text(endpoint.describe())
}

/// How **this** deck is KEYED — the other half of the pair [`deck_path_text`]
/// writes, and the one PRD #742 M5 added (`DesktopConnection::deck_id`).
///
/// `EndpointIdentity::wire_id()` and nothing else. The identity is where the
/// judgement lives — a new `RemoteEndpoint` field joins it by derive — so this
/// is one call rather than a second opinion about which fields name a deck,
/// which is the shape the defect took the first time: `describe()` was a
/// perfectly good display string that nobody had asked to be an identity.
///
/// Not run through [`safe_display_text`], deliberately and unlike its sibling.
/// The value is 21 ASCII bytes this build mints from a hash; a scrub would be
/// theatre over a string with no user-supplied byte in it, and the reader of
/// THIS line should be looking at `wire_id` rather than at a sanitiser to see
/// why the value is safe.
pub(crate) fn deck_wire_id(endpoint: &Endpoint) -> String {
    endpoint.identity().wire_id()
}

/// How an UNCONFIGURED deck is keyed on the wire (PRD #742 M12).
///
/// The row's own [`crate::settings::EndpointId`] under a prefix that
/// [`deck_wire_id`] can never produce: that mints `deck-<16 hex>`, so
/// `unconfigured-…` is disjoint from it whatever a user names a row — which
/// matters because the webview keys React elements, per-deck maps and the
/// `agentKey` composite on this value alongside real deck ids.
///
/// Not run through [`safe_display_text`], for the same reason [`deck_wire_id`]
/// is not: `EndpointId` accepts ASCII alphanumerics, `-` and `_` and nothing
/// else (its `Deserialize` runs the constructor's check), so there is no
/// user-supplied byte here that a scrub could act on.
pub(crate) fn unconfigured_deck_id(id: &crate::settings::EndpointId) -> String {
    format!("unconfigured-{}", id.as_str())
}

/// The unconfigured half of the fleet as [`DesktopSnapshot::unconfigured`]
/// carries it (PRD #742 M12).
///
/// One read of the applied selection, like [`observed_fleet`], and every
/// `DesktopSnapshot` construction calls both — the two lists have to describe
/// the same document or the webview gets an id in `fleet` with nothing to build
/// its group from.
pub(crate) fn unconfigured_fleet() -> Vec<UnconfiguredDeckDto> {
    unconfigured_decks()
        .into_iter()
        .map(|deck| UnconfiguredDeckDto {
            deck_id: unconfigured_deck_id(&deck.id),
            label: safe_display_text(deck.label),
            reason: UNCONFIGURED_DECK_REASON.to_string(),
            name: deck.name.map(|name| name.as_str().to_string()),
        })
        .collect()
}

/// The connectable half of the fleet as [`DesktopSnapshot::observed`] carries
/// it — every observed deck NAMED, whether or not it has reported (PRD #742
/// M14).
///
/// One read of the applied selection, like [`observed_fleet`] and
/// [`unconfigured_fleet`], and in the same order as the `observed` half of
/// [`observed_fleet`] before its selected-first rotation. That rotation is
/// deliberately not applied here: the webview renders a deck out of this list
/// only while it has not reported, and such a deck is never the one leading the
/// fleet — the leader is the deck the bootstrap answered.
///
/// **The webview derives "has not reported yet" from THIS list and not from
/// [`DesktopSnapshot::fleet`]**, which is what keeps a torn read between the
/// two cheap: the three lists are three reads, so a save landing between them
/// can pair one document's `fleet` with another's `observed`, and an id in
/// `fleet` with nothing here to name it would otherwise be an unnameable group.
/// Deriving from here cannot produce one — every entry carries its own name —
/// and the next arrival restates all three.
/// The name a deck the fleet observes has in the shared deck list (issue
/// #1426), under the applied document — `None` for the local deck and for a
/// remote row with no usable name.
///
/// Matched by [`EndpointIdentity`], the fleet's own key, never by
/// `describe()`, for [`deck_is_observed`]'s reason.
pub(crate) fn deck_name(endpoint: &Endpoint) -> Option<String> {
    let key = endpoint.identity();
    applied_selection()
        .names
        .into_iter()
        .find(|(identity, _)| *identity == key)
        .map(|(_, name)| name)
}

/// Every connectable remote row's name, keyed by its endpoint's identity.
fn deck_names(
    settings: &crate::settings::DesktopSettings,
) -> Vec<(dot_agent_deck::daemon_client::EndpointIdentity, String)> {
    settings
        .endpoints
        .iter()
        .flat_map(|endpoints| endpoints.remote.iter())
        .filter_map(|row| {
            let name = row.name.as_ref()?.as_str().to_string();
            Some((Endpoint::Remote(row.endpoint()?).identity(), name))
        })
        .collect()
}

/// Whether the applied selection is All Decks — [`DesktopSnapshot::all_decks`].
pub(crate) fn all_decks_applied() -> bool {
    selected_deck().all_decks
}

pub(crate) fn observed_fleet_decks() -> Vec<ObservedDeckDto> {
    observed_decks()
        .iter()
        .map(|endpoint| ObservedDeckDto {
            deck_id: deck_wire_id(endpoint),
            label: deck_path_text(endpoint),
            deck_kind: selection_fields(endpoint).0,
            name: deck_name(endpoint),
        })
        .collect()
}

/// What a deck with no address says instead of a state.
///
/// The fleet view's idiom for the same fact
/// [`crate::settings::SelectionFallback::NoRemoteSocket`] states in the
/// selector's — deliberately the settings panel's own vocabulary rather than a
/// third one, because a user who sees this is being sent to that panel.
pub(crate) const UNCONFIGURED_DECK_REASON: &str =
    "Not configured yet — press Test connection in Settings.";

/// The observed fleet as [`DesktopSnapshot::fleet`] carries it — every observed
/// deck's [`deck_wire_id`], selected deck first, never empty (PRD #742 M5).
///
/// # The two invariants are enforced here, not assumed
///
/// [`crate::settings::EndpointSettings::connectable_endpoints`] already yields
/// them — it is `[resolve().endpoint]` for every selection but `All`, and `All`
/// leads with the local deck, which is what `All` resolves to. This
/// re-establishes them anyway, because they are what the webview's `fleet[0]`
/// reads as "the selected deck" and a silently wrong answer there binds every
/// single-deck surface to somebody else's machine. Restating a property the
/// producer already has is cheap; discovering it moved is not.
///
/// # This is the DISPLAY set, and it is wider than the connectable one
///
/// PRD #742 M12: a configured row with no socket path is in here, under
/// [`unconfigured_deck_id`], and is deliberately not in [`observed_decks`].
/// It is a deck the user created and should see — so it gets a group and a
/// place in the fleet's denominator — and there is no address to give a
/// watcher, a tunnel or a handshake. Conflating the two sets is what made a
/// socketless deck vanish from the overview entirely: absent from the
/// numerator, absent from the denominator, and with no group on screen.
///
/// A selected deck that is somehow absent from the observed set is PREPENDED
/// rather than dropped: the app is talking to it either way, so a fleet that
/// omitted it would render the deck screen's own agents under no group at all.
pub(crate) fn observed_fleet() -> Vec<String> {
    // ONE read for both halves (PRD #742 M8). It used to be `selected_endpoint()`
    // followed by `observed_decks()`, which is two, and a save landing between
    // them produced a fleet whose head named a deck the list did not contain —
    // repaired below by the prepend, but repaired rather than prevented.
    let applied = applied_selection();
    let selected = deck_wire_id(&applied.selected.endpoint);
    let mut fleet: Vec<String> = applied.observed.iter().map(deck_wire_id).collect();
    // PRD #742 M12: the configured decks with no address, after the ones that
    // have one. They are members of the fleet and never of the connectable set,
    // so this is the one place the two lists are added together — and it is the
    // display side, which is the only side that wants them.
    fleet.extend(
        applied
            .unconfigured
            .iter()
            .map(|deck| unconfigured_deck_id(&deck.id)),
    );
    match fleet.iter().position(|id| *id == selected) {
        Some(0) => {}
        Some(at) => {
            let id = fleet.remove(at);
            fleet.insert(0, id);
        }
        None => fleet.insert(0, selected),
    }
    fleet
}

/// The disconnected snapshot **for one deck** (PRD #742 M3 takes the endpoint).
///
/// Every failure path in `snapshot_with` reaches here, and each of them already
/// had the endpoint in hand — so before M3 a fleet's unreachable deck reported
/// its failure under the *selected* deck's name, which on the overview would
/// have painted a healthy deck as disconnected.
pub(crate) fn disconnected_snapshot(
    endpoint: &Endpoint,
    error: impl AsRef<str>,
) -> DesktopSnapshot {
    let (deck_kind, local_only_reason, selection_fallback) = selection_fields(endpoint);
    DesktopSnapshot {
        connection: DesktopConnection {
            status: ConnectionStatus::Disconnected,
            socket_path: deck_path_text(endpoint),
            deck_id: deck_wire_id(endpoint),
            error: Some(safe_message(error)),
            error_detail: None,
            client_protocol_version: PROTOCOL_VERSION,
            server_protocol_version: None,
            client_build_version: dot_agent_deck::build_id::local_build_id(),
            daemon_build_version: None,
            daemon_version: None,
            running_agent_count: None,
            build_stamp_mismatch_only: false,
            deck_kind,
            local_only_reason,
            // Issue #1073: no Stop is offered on a deck that is not answering.
            stop_daemon_reason: None,
            selection_fallback,
            // Nothing was advertised because nothing answered. A disconnected
            // screen is already saying the only thing there is to say.
            project_actions_reason: None,
            new_agent_reason: None,
            listing_options: false,
            fleet_view: false,
            upgrade_offer: dot_agent_deck::daemon_upgrade::UpgradeOffer::Unknown,
            disconnected_reason: None,
            hook_binary_notices: Vec::new(),
            trust_requests: Vec::new(),
            agent_permissions: None,
            incarnation: Incarnation::default(),
        },
        agents: Vec::new(),
        // Issue #887: nothing answered, so this daemon reported no revision.
        schedule_revision: None,
        protocol_version: PROTOCOL_VERSION,
        source: "daemon",
        fleet: observed_fleet(),
        unconfigured: unconfigured_fleet(),
        observed: observed_fleet_decks(),
        all_decks: all_decks_applied(),
        // Nothing answered, so nothing was asked.
        host_metrics: None,
        ended_roles: Vec::new(),
        snapshot_seq: next_snapshot_seq(),
    }
}

/// What `desktop_start_daemon` resolves with (issue #1490): `outcome` is
/// `started` or `already-running`, `host` the machine the daemon runs on as
/// the user reads it, and `snapshot` the deck, now connected.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartDaemonResultDto {
    pub outcome: &'static str,
    pub host: String,
    pub snapshot: DesktopSnapshot,
}

/// What `desktop_start_daemon` rejects with (issue #1490): a bare sentence for
/// every failure but a start that failed, which rejects with
/// `{ message, failure, detail }` so the technical half — the spawn error, what
/// ssh printed — reaches a disclosure instead of being dropped (PR #1623
/// review). `desktop/src/lib/actionError.ts`'s `StartDaemonError` is the
/// webview's half. Serialize-only, like [`DesktopActionError`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DesktopStartDaemonError {
    Message(String),
    Failed(DesktopStartFailure),
}

impl From<String> for DesktopStartDaemonError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

/// A start that failed — see [`DesktopStartDaemonError`]. Every string
/// through [`safe_message`]: the detail can quote what a remote printed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopStartFailure {
    pub message: String,
    pub failure: dot_agent_deck::daemon_start::StartFailure,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl DesktopStartFailure {
    pub(crate) fn new(problem: &dot_agent_deck::daemon_start::StartProblem) -> Self {
        Self {
            message: safe_message(&problem.message),
            failure: problem.failure,
            detail: problem.detail.as_deref().map(safe_message),
        }
    }
}

/// [`disconnected_snapshot`], carrying why the deck is not connected and the
/// control that earns (issue #1490).
pub(crate) fn disconnected_snapshot_because(
    endpoint: &Endpoint,
    error: impl AsRef<str>,
    reason: &dot_agent_deck::daemon_start::DisconnectedReason,
) -> DesktopSnapshot {
    let mut snapshot = disconnected_snapshot(endpoint, error);
    snapshot.connection.disconnected_reason = Some(DisconnectedReasonDto::new(endpoint, reason));
    snapshot
}

pub(crate) fn validate_agent_id(agent_id: &str) -> Result<(), String> {
    if agent_id.is_empty()
        || agent_id.len() > AGENT_ID_MAX_BYTES
        || agent_id.chars().any(char::is_control)
    {
        return Err(format!(
            "agentId must be 1..={AGENT_ID_MAX_BYTES} bytes without control characters"
        ));
    }
    Ok(())
}

pub(crate) fn validate_dimensions(rows: u16, cols: u16) -> Result<(u16, u16), String> {
    if rows == 0 || cols == 0 {
        return Err(format!(
            "rows and cols must be greater than zero (got {rows}x{cols})"
        ));
    }
    // Issue #747: through the shared helper rather than a second copy of the
    // `.min()` pair, so the desktop bridge cannot drift from the TUI and the
    // daemon about what geometry a resize request actually produces.
    Ok(clamp_pty_dims(rows, cols))
}

pub(crate) fn validate_command(command: Option<&str>) -> Result<(), String> {
    if let Some(command) = command {
        if command.trim().is_empty() {
            return Err("command must not be empty or whitespace-only".into());
        }
        if command.len() > COMMAND_MAX_BYTES || command.contains('\0') {
            return Err(format!(
                "command must be at most {COMMAND_MAX_BYTES} bytes and contain no NUL"
            ));
        }
    }
    Ok(())
}

pub(crate) fn validate_start_fields(
    command: Option<&str>,
    cwd: Option<&str>,
    display_name: Option<&str>,
    rows: u16,
    cols: u16,
) -> Result<(u16, u16), String> {
    validate_command(command)?;
    if let Some(cwd) = cwd
        && !is_valid_cwd(cwd)
    {
        return Err("cwd is invalid, oversized, empty, or contains control characters".into());
    }
    if let Some(display_name) = display_name
        && !is_valid_display_name(display_name)
    {
        return Err(
            "displayName is invalid, oversized, empty, or contains control characters".into(),
        );
    }
    validate_dimensions(rows, cols)
}

pub(crate) fn validate_terminal_input(data: &[u8]) -> Result<(), String> {
    if data.len() > TERMINAL_INPUT_MAX_BYTES {
        return Err(format!(
            "terminal input chunk exceeds the {TERMINAL_INPUT_MAX_BYTES}-byte limit"
        ));
    }
    Ok(())
}

pub(crate) fn mint_desktop_pane_id() -> String {
    static NONCE: OnceLock<u64> = OnceLock::new();
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let nonce = *NONCE.get_or_init(|| {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        std::process::id().hash(&mut hasher);
        if let Ok(duration) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            duration.as_nanos().hash(&mut hasher);
        }
        hasher.finish()
    });
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let pane_id = format!("desktop-{nonce:016x}-{sequence}");
    debug_assert!(is_valid_pane_id_env(&pane_id));
    pane_id
}

#[cfg(test)]
mod tests {

    /// PRD #2662 M5c: the New agent form's Substrate fields, as the TUI's form
    /// decides them. A deck that offers Substrate carries its default and no
    /// setup; one that offers setup carries the daemon's setup state and no
    /// default; one that offers neither carries nothing, even when its options
    /// name a state (the client's capability check says no). Only a daemon
    /// that predates Substrate carries the two sentences, in the daemon
    /// crate's words.
    #[test]
    fn the_new_agent_form_s_substrate_fields_follow_the_tui_s_questions() {
        use dot_agent_deck::daemon_protocol::{
            RunsIn, SUBSTRATE_DAEMON_TOO_OLD, SUBSTRATE_ROLES_RUN_LOCALLY,
        };
        use dot_agent_deck::substrate::placement::{SetupState, SubstrateOffer};
        let offer = SubstrateOffer {
            image: None,
            size: "2 CPU, 4Gi".into(),
            default_runs_in: Some(RunsIn::Substrate),
        };
        assert_eq!(
            super::substrate_placement(Some(&offer), None, true, false),
            (None, Some(RunsIn::Substrate))
        );
        let incomplete = SetupState::Incomplete {
            missing: vec!["image".into()],
        };
        assert_eq!(
            super::substrate_placement(None, Some(&incomplete), false, true),
            (Some(incomplete.clone()), None)
        );
        assert_eq!(
            super::substrate_placement(None, Some(&incomplete), false, false),
            (None, None)
        );
        assert_eq!(super::substrate_notices(false), (None, None));
        assert_eq!(
            super::substrate_notices(true),
            (
                Some(SUBSTRATE_DAEMON_TOO_OLD.to_string()),
                Some(SUBSTRATE_ROLES_RUN_LOCALLY.to_string())
            )
        );
        // The webview reads them in camelCase, the state as the daemon sends it.
        let shown = serde_json::to_value(super::DesktopNewAgentOptions::Deck {
            default_command: None,
            default_dir: None,
            agents: Vec::new(),
            authoring_kinds: Vec::new(),
            last_command: None,
            installed_agents: Vec::new(),
            substrate: false,
            substrate_setup: Some(SetupState::NotSetUp),
            default_runs_in: Some(RunsIn::Local),
            substrate_notice: None,
            substrate_roles_notice: None,
        })
        .expect("serializable");
        assert_eq!(
            shown["substrateSetup"],
            serde_json::json!({"state": "not-set-up"})
        );
        assert_eq!(shown["defaultRunsIn"], "local");
        assert!(shown.get("substrateNotice").is_none());
        let older = serde_json::to_value(super::DesktopNewAgentOptions::Unsupported {
            desktop_agents: Vec::new(),
            last_command: None,
            substrate_notice: Some(SUBSTRATE_DAEMON_TOO_OLD.into()),
            substrate_roles_notice: Some(SUBSTRATE_ROLES_RUN_LOCALLY.into()),
        })
        .expect("serializable");
        assert_eq!(older["substrateNotice"], SUBSTRATE_DAEMON_TOO_OLD);
        assert_eq!(older["substrateRolesNotice"], SUBSTRATE_ROLES_RUN_LOCALLY);
    }

    /// PRD #2662 M3: an ended Substrate role reaches the webview with the badge
    /// its ended card, row and pane show, in the daemon crate's words: `link
    /// lost` for the role whose link the deck lost for good, plain `Substrate`
    /// for one that ended otherwise, and nothing for a local role.
    #[test]
    fn an_ended_substrate_role_carries_its_badge_to_the_webview() {
        use dot_agent_deck::agent_pty::{LinkView, PlacementView};
        let ended = |link: Option<LinkView>| dot_agent_deck::ended_role::EndedRole {
            pane_id: "pane-2".into(),
            agent_id: "2".into(),
            role_index: 1,
            role_name: "coder".into(),
            orchestration_id: Some("orch-2662".into()),
            orchestration_name: "checkout-team".into(),
            display_title: None,
            termination: None,
            last_output: Vec::new(),
            placement: dot_agent_deck::ended_role::placement_at_end(link.map(|link| {
                PlacementView {
                    link,
                    ..PlacementView::starting_in_substrate()
                }
            })),
        };
        let badge = |link| {
            serde_json::to_value(DesktopEndedRole::from(ended(link))).unwrap()["placement"].clone()
        };
        assert_eq!(badge(Some(LinkView::Failed)), "Substrate · link lost");
        assert_eq!(badge(Some(LinkView::Connected)), "Substrate");
        assert!(badge(None).is_null());
    }

    /// Two daemons on the dashboard: the selected one differs from the owner.
    #[cfg(unix)]
    fn config_gen_fleet(selected: Endpoint, owner: Endpoint) -> impl Drop {
        struct Restore(Option<AppliedSelection>);
        impl Drop for Restore {
            fn drop(&mut self) {
                *APPLIED_SELECTION.write().unwrap() = self.0.take();
            }
        }
        let previous = APPLIED_SELECTION
            .write()
            .unwrap()
            .replace(AppliedSelection {
                selected: SelectedDeck {
                    endpoint: selected.clone(),
                    fallback: None,
                    all_decks: false,
                },
                observed: vec![selected, owner],
                ..AppliedSelection::default()
            });
        Restore(previous)
    }

    /// Invoke the actual command from the main webview on Tauri's mock runtime.
    #[cfg(unix)]
    fn config_gen_ipc(
        state: crate::terminal::DesktopState,
        deck_id: &str,
        incarnation: &str,
    ) -> serde_json::Value {
        use tauri::ipc::{CallbackFn, InvokeBody};
        use tauri::test::{INVOKE_KEY, get_ipc_response, mock_builder};
        use tauri::webview::InvokeRequest;
        let app = mock_builder()
            .manage(state)
            .invoke_handler(tauri::generate_handler![crate::desktop_generate_config])
            .build(crate::app_context())
            .expect("a mock app");
        let main = tauri::WebviewWindowBuilder::new(
            &app,
            crate::pr_browser::MAIN_WEBVIEW_LABEL,
            tauri::WebviewUrl::default(),
        )
        .build()
        .expect("the main webview");
        get_ipc_response(&main, InvokeRequest {
            cmd: "desktop_generate_config".into(), callback: CallbackFn(0), error: CallbackFn(1),
            url: "tauri://localhost".parse().unwrap(),
            body: InvokeBody::Json(serde_json::json!({
                "deckId": deck_id, "agentId": "1", "paneId": "pane-1", "incarnation": incarnation,
            })),
            headers: Default::default(), invoke_key: INVOKE_KEY.to_string(),
        }).expect("the command returns a named outcome").deserialize().unwrap()
    }

    /// Scenario: Generate config through Tauri IPC for an agent whose daemon differs from the selected daemon. The owner alone receives the captured pane/agent request; sent, old-daemon and failed answers return the shared user-visible sentence, with no generic fallback on an old daemon.
    #[cfg(unix)]
    #[test]
    fn config_gen_001_desktop_routes_to_the_owner_and_maps_every_outcome() {
        use crate::restart_binding_tests::RestartingDeck;
        use dot_agent_deck::config_gen::{
            CONFIG_GEN_SENT_MESSAGE, CONFIG_GEN_UPGRADE_MESSAGE, config_gen_failed_message,
        };
        use dot_agent_deck::daemon_client::ClientError;
        use dot_agent_deck::daemon_protocol::AttachResponse;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _selection = runtime.block_on(SELECTION_LOCK.lock());
        let (selected, owner) = {
            let _entered = runtime.enter();
            (
                RestartingDeck::start("config-selected", "selected-a"),
                RestartingDeck::start("config-owner", "owner-a"),
            )
        };
        let _fleet = config_gen_fleet(selected.endpoint(), owner.endpoint());
        let wire = deck_wire_id(&owner.endpoint());
        for outcome in ["sent", "unsupported", "failed"] {
            owner.config_generation(
                outcome != "unsupported",
                (outcome == "failed").then(|| AttachResponse::err("target refused")),
            );
            let answer = config_gen_ipc(crate::terminal::DesktopState::default(), &wire, "owner-a");
            assert_eq!(answer["outcome"], outcome);
            let expected = match outcome {
                "sent" => CONFIG_GEN_SENT_MESSAGE.to_string(),
                "unsupported" => CONFIG_GEN_UPGRADE_MESSAGE.to_string(),
                _ => config_gen_failed_message(&ClientError::Server("target refused".into())),
            };
            assert_eq!(answer["message"], expected);
            assert_eq!(
                answer["messageId"].as_str(),
                (outcome == "sent").then_some("m-config")
            );
            assert!(
                selected.received_by("selected-a").is_empty(),
                "the selected daemon must not receive the owner's action"
            );
            let requests = owner.config_requests();
            if outcome == "unsupported" {
                assert!(requests.is_empty());
            } else {
                assert_eq!(requests.len(), 1);
                assert_eq!(requests[0]["pane_id"], "pane-1");
                assert_eq!(requests[0]["expected_agent_id"], "1");
            }
            assert!(
                !owner
                    .received_by("owner-a")
                    .iter()
                    .any(|op| op == "post-message"),
                "generation must never fall back to a generic inbox post"
            );
        }
    }

    /// Scenario: Confirm Generate config through Tauri on a daemon that receives the request but never answers it. The result carries exactly the shared client timeout sentence used by the TUI, with no claim of successful delivery.
    #[cfg(unix)]
    #[test]
    fn config_gen_001_desktop_timeout_uses_the_shared_client_failure_sentence() {
        use crate::restart_binding_tests::RestartingDeck;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _selection = runtime.block_on(SELECTION_LOCK.lock());
        let owner = {
            let _entered = runtime.enter();
            RestartingDeck::start("config-timeout", "owner-a")
        };
        let _fleet = config_gen_fleet(owner.endpoint(), owner.endpoint());
        owner.silence_config_generation();
        let answer = config_gen_ipc(
            crate::terminal::DesktopState::default(),
            &deck_wire_id(&owner.endpoint()),
            "owner-a",
        );
        assert_eq!(answer["outcome"], "failed");
        assert!(answer.get("messageId").is_none());
        assert_eq!(owner.config_requests().len(), 1);
        assert_eq!(
            answer["message"],
            dot_agent_deck::config_gen::config_gen_failed_message(
                &dot_agent_deck::daemon_client::ClientError::TimedOut(
                    std::time::Duration::from_secs(15)
                )
            )
        );
    }

    /// Scenario: A confirmation was opened on daemon process A, then the daemon restarts and reuses the agent id on process B. Confirming through Tauri shows the shared failure sentence and sends B nothing; a confirmation captured from B succeeds as a control.
    #[cfg(unix)]
    #[test]
    fn config_gen_001_desktop_refuses_a_restarted_target() {
        use crate::restart_binding_tests::RestartingDeck;
        use dot_agent_deck::daemon_client::AGENT_GONE_AFTER_RESTART;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _selection = runtime.block_on(SELECTION_LOCK.lock());
        let (selected, owner) = {
            let _entered = runtime.enter();
            (
                RestartingDeck::start("config-selected", "selected-a"),
                RestartingDeck::start("config-restart", "owner-a"),
            )
        };
        let _fleet = config_gen_fleet(selected.endpoint(), owner.endpoint());
        let state = crate::terminal::DesktopState::default();
        runtime
            .block_on(state.daemon.trusted(&owner.endpoint()))
            .expect("the original daemon is trusted");
        owner.restart_as("owner-b");
        let wire = deck_wire_id(&owner.endpoint());
        let answer = config_gen_ipc(state, &wire, "owner-a");
        assert_eq!(answer["outcome"], "failed");
        assert_eq!(
            answer["message"],
            dot_agent_deck::config_gen::config_gen_failed_message(&AGENT_GONE_AFTER_RESTART)
        );
        assert!(owner.received_by("owner-b").is_empty());
        let answer = config_gen_ipc(crate::terminal::DesktopState::default(), &wire, "owner-b");
        assert_eq!(answer["outcome"], "sent");
        assert_eq!(owner.config_requests().len(), 1);
        assert!(selected.received_by("selected-a").is_empty());
    }

    /// Scenario (PRD #1258 M4): a daemon's host answer reaches the webview as
    /// the camelCase `hostMetrics` shape, with absent readings omitted rather
    /// than zeroed, the daemon's health levels passed through beside their
    /// numbers (and absent where it sent none), and the time the bridge held
    /// the answer added to its age; an incapable daemon is `not-available`.
    #[test]
    fn host_metrics_dto_keeps_absence_and_ages_a_held_answer() {
        use dot_agent_deck::daemon_client::HostMetricsReport;
        let metrics: dot_agent_deck::daemon_protocol::HostMetrics =
            serde_json::from_value(serde_json::json!({
                "disks": [{"role": "working_root", "free_bytes": 10, "total_bytes": 20,
                           "level": "warn"},
                          {"role": "temp_root"}],
                "cpu_count": 8,
                "memory_level": "critical",
                "sampled_at_ms": 1_700_000_000_000_u64,
                "sample_age_ms": 1500
            }))
            .unwrap();
        let dto = HostMetricsReportDto::from_report(
            &HostMetricsReport::Available(metrics),
            std::time::Duration::from_millis(250),
        );
        assert_eq!(
            serde_json::to_value(&dto).unwrap(),
            serde_json::json!({
                "status": "available",
                "metrics": {
                    "disks": [{"role": "working_root", "freeBytes": 10, "totalBytes": 20,
                               "level": "warn"},
                              {"role": "temp_root"}],
                    "cpuCount": 8,
                    "memoryLevel": "critical",
                    "sampledAtMs": 1_700_000_000_000_u64,
                    "sampleAgeMs": 1750
                }
            })
        );
        assert_eq!(
            serde_json::to_value(HostMetricsReportDto::from_report(
                &HostMetricsReport::NotAvailable,
                std::time::Duration::ZERO
            ))
            .unwrap(),
            serde_json::json!({"status": "not-available"})
        );
    }

    /// Scenario (PRD #1258 audit A2): a report carrying more roles than the
    /// client's bound, one of them far longer than a role may be, reaches the
    /// webview as at most the bound's number of roles, each clamped on a
    /// character boundary.
    #[test]
    fn host_metrics_dto_bounds_a_hostile_report() {
        use dot_agent_deck::daemon_client::HostMetricsReport;
        use dot_agent_deck::daemon_protocol::{
            DiskUsage, HostMetrics, MAX_DISK_ROLES, MAX_ROLE_BYTES,
        };
        let mut disks = vec![DiskUsage {
            role: "é".repeat(10_000),
            free_bytes: None,
            total_bytes: None,
            level: None,
        }];
        disks.extend((0..1000).map(|i| DiskUsage {
            role: format!("role{i}"),
            free_bytes: None,
            total_bytes: None,
            level: None,
        }));
        let dto = HostMetricsReportDto::from_report(
            &HostMetricsReport::Available(HostMetrics {
                disks,
                load_per_cpu: None,
                cpu_count: None,
                memory_used_bytes: None,
                memory_available_bytes: None,
                load_level: None,
                memory_level: None,
                sampled_at_ms: 1,
                sample_age_ms: 0,
            }),
            std::time::Duration::ZERO,
        );
        let HostMetricsReportDto::Available { metrics } = dto else {
            panic!("available");
        };
        assert_eq!(metrics.disks.len(), MAX_DISK_ROLES);
        let first = &metrics.disks[0].role;
        assert!(
            first.len() <= MAX_ROLE_BYTES + '…'.len_utf8(),
            "{}",
            first.len()
        );
        assert!(first.ends_with('…'));
    }

    use super::*;

    // -----------------------------------------------------------------------
    // PRD #741 M7 — the selection, and the two things it decides on screen
    // -----------------------------------------------------------------------

    /// A document whose `[endpoints]` selection names a connectable remote row.
    fn selecting_a_remote_deck() -> crate::settings::DesktopSettings {
        use crate::settings::{
            DesktopSettings, EndpointId, EndpointSettings, RemoteEndpointSettings, Selection,
        };
        use dot_agent_deck::remote_tunnel::{Hostname, RemoteSocketPath};

        let id = EndpointId::parse("deck00000000000b").expect("a valid id");
        let mut row = RemoteEndpointSettings::new(
            id.clone(),
            Hostname::parse("build-box").expect("a valid host"),
        );
        row.user = Some(dot_agent_deck::remote_tunnel::SshUser::parse("deploy").expect("user"));
        row.socket = Some(
            RemoteSocketPath::parse("/run/user/1000/dot-agent-deck-attach.sock").expect("path"),
        );
        DesktopSettings {
            endpoints: Some(EndpointSettings {
                remote: vec![row],
                selection: Selection::One(id),
            }),
            ..DesktopSettings::default()
        }
    }

    /// Apply `settings`, run `body`, and restore the default selection.
    fn with_selection<T>(
        settings: &crate::settings::DesktopSettings,
        body: impl FnOnce() -> T,
    ) -> T {
        let guard = SELECTION_LOCK.blocking_lock();
        apply_settings_selection(settings);
        let result = body();
        apply_settings_selection(&crate::settings::DesktopSettings::default());
        drop(guard);
        result
    }

    /// The fleet on the wire lists the unaddressed deck; the set anything
    /// connects to does not (PRD #742 M12).
    ///
    /// The split at the seam the webview reads. Both halves come from ONE
    /// applied document, so this also pins that `apply_settings_selection`
    /// stores them together — a reader that got the two from different saves
    /// could show an unconfigured group for a deck that had just gained an
    /// address, beside the real group its new watcher emits.
    #[test]
    fn the_wire_fleet_carries_the_unaddressed_deck_and_the_observed_set_does_not() {
        use crate::settings::{EndpointId, EndpointSettings, RemoteEndpointSettings, Selection};
        use dot_agent_deck::remote_tunnel::{Hostname, RemoteSocketPath};

        let connectable = |index: usize, host: &str| {
            let id = EndpointId::parse(&format!("deck00000000000{index}")).expect("a valid id");
            let mut row =
                RemoteEndpointSettings::new(id, Hostname::parse(host).expect("a valid host"));
            row.socket = Some(RemoteSocketPath::parse("/run/deck.sock").expect("a path"));
            row
        };
        let halfway = EndpointId::parse("halfway").expect("a valid id");
        let settings = crate::settings::DesktopSettings {
            endpoints: Some(EndpointSettings {
                remote: vec![
                    connectable(0, "build-box.example.com"),
                    connectable(1, "laptop.example.com"),
                    RemoteEndpointSettings::new(
                        halfway.clone(),
                        Hostname::parse("relay.example.com").expect("a valid host"),
                    ),
                ],
                selection: Selection::All,
            }),
            ..crate::settings::DesktopSettings::default()
        };

        with_selection(&settings, || {
            let wire = observed_fleet();
            assert_eq!(
                wire.len(),
                4,
                "the local deck, the two with an address, and the one without — the \
                 denominator the overview header states: {wire:?}"
            );
            assert!(
                wire.contains(&unconfigured_deck_id(&halfway)),
                "the unaddressed deck is a member of the fleet: {wire:?}"
            );
            assert_eq!(
                wire[0],
                deck_wire_id(&selected_endpoint()),
                "and the selected deck still leads, which every single-deck surface reads"
            );
            assert_eq!(
                observed_decks().len(),
                3,
                "while the set that gets a watcher, a tunnel and a handshake is unchanged"
            );

            let stated = unconfigured_fleet();
            assert_eq!(stated.len(), 1, "one deck to render as unconfigured");
            assert_eq!(stated[0].deck_id, unconfigured_deck_id(&halfway));
            assert_eq!(stated[0].label, "relay.example.com");
            assert!(
                !stated[0].reason.is_empty(),
                "the group needs a sentence saying why it is empty"
            );
            assert!(
                stated.iter().all(|deck| !deck.deck_id.starts_with("deck-")),
                "an unconfigured id must never look like a real one: {stated:?}"
            );
        });
    }

    /// Issue #1426: the fleet on the wire carries each remote deck's name from
    /// the shared deck list, beside the address label and the key — a named
    /// connectable deck, a named socketless one, a remote with no usable name
    /// (no `name` at all) and the local deck (never one).
    #[test]
    fn the_wire_fleet_carries_each_remote_deck_s_name() {
        use crate::settings::{EndpointId, EndpointSettings, RemoteEndpointSettings, Selection};
        use dot_agent_deck::deck_list::DeckName;
        use dot_agent_deck::remote_tunnel::{Hostname, RemoteSocketPath};

        let row = |id: &str, host: &str, name: Option<&str>, socket: bool| {
            let mut row = RemoteEndpointSettings::new(
                EndpointId::parse(id).expect("a valid id"),
                Hostname::parse(host).expect("a valid host"),
            );
            row.name = name.map(|name| DeckName::parse(name).expect("a valid name"));
            if socket {
                row.socket = Some(RemoteSocketPath::parse("/run/deck.sock").expect("a path"));
            }
            row
        };
        let settings = crate::settings::DesktopSettings {
            endpoints: Some(EndpointSettings {
                remote: vec![
                    row(
                        "named0000000001",
                        "build-box.example.com",
                        Some("build-box"),
                        true,
                    ),
                    row("plain0000000001", "plain.example.com", None, true),
                    row("halfway00000001", "relay.example.com", Some("relay"), false),
                ],
                selection: Selection::All,
            }),
            ..crate::settings::DesktopSettings::default()
        };

        with_selection(&settings, || {
            let named: Vec<(&str, String, Option<String>)> = observed_fleet_decks()
                .into_iter()
                .map(|entry| (entry.deck_kind, entry.label, entry.name))
                .collect();
            assert_eq!(
                named.iter().filter(|(kind, _, _)| *kind == "local").count(),
                1
            );
            assert!(
                named
                    .iter()
                    .filter(|(kind, _, _)| *kind == "local")
                    .all(|(_, _, name)| name.is_none()),
                "the local deck has no registry name: {named:?}"
            );
            let remote: Vec<_> = named
                .iter()
                .filter(|(kind, _, _)| *kind == "remote")
                .map(|(_, label, name)| (label.as_str(), name.as_deref()))
                .collect();
            assert_eq!(
                remote,
                [
                    ("build-box.example.com", Some("build-box")),
                    ("plain.example.com", None),
                ],
                "the label stays the address; the name rides beside it"
            );

            let unconfigured = unconfigured_fleet();
            assert_eq!(unconfigured.len(), 1);
            assert_eq!(unconfigured[0].label, "relay.example.com");
            assert_eq!(unconfigured[0].name.as_deref(), Some("relay"));

            let json = serde_json::to_value(observed_fleet_decks()).expect("serializes");
            let names: Vec<_> = json
                .as_array()
                .expect("an array")
                .iter()
                .map(|entry| entry.get("name").cloned())
                .collect();
            assert!(
                names.contains(&Some(serde_json::json!("build-box"))),
                "sent as `name`: {json}"
            );
            assert!(
                names.contains(&None),
                "absent, not null, without one: {json}"
            );
        });
    }

    /// Every connectable deck is NAMED on the wire, so a deck that has not
    /// reported yet can still be rendered as itself (PRD #742 M14).
    ///
    /// The webview draws a group for every observed deck the moment the first
    /// snapshot lands — that is what keeps the header's denominator still while
    /// a remote deck's tunnel is being established, instead of `1/1` becoming
    /// `2/2` under the reader. It cannot name that group from
    /// [`DesktopSnapshot::fleet`], whose entries are [`deck_wire_id`] hashes,
    /// and a nameless group would fall through to "Local deck" for a remote
    /// deck. So the label and the kind ride along, exactly as
    /// [`unconfigured_fleet`] carries them for a row with no address.
    ///
    /// The pairing is what matters and is what is asserted: each entry's
    /// `deck_id` is the key that deck's own snapshot will arrive under, and its
    /// `label` is the string that snapshot will carry — so nothing about the
    /// group moves when the deck finally reports.
    #[test]
    fn every_observed_deck_is_named_on_the_wire_before_it_reports() {
        use crate::settings::{EndpointId, EndpointSettings, RemoteEndpointSettings, Selection};
        use dot_agent_deck::remote_tunnel::{Hostname, RemoteSocketPath};

        let id = EndpointId::parse("buildbox0000000").expect("a valid id");
        let mut row = RemoteEndpointSettings::new(
            id,
            Hostname::parse("build-box.example.com").expect("a valid host"),
        );
        row.socket = Some(RemoteSocketPath::parse("/run/deck.sock").expect("a path"));
        let settings = crate::settings::DesktopSettings {
            endpoints: Some(EndpointSettings {
                remote: vec![row],
                selection: Selection::All,
            }),
            ..crate::settings::DesktopSettings::default()
        };

        with_selection(&settings, || {
            let named = observed_fleet_decks();
            let observed = observed_decks();
            assert_eq!(
                named.len(),
                observed.len(),
                "one named entry per connectable deck: {named:?}"
            );
            for (entry, endpoint) in named.iter().zip(observed.iter()) {
                assert_eq!(
                    entry.deck_id,
                    deck_wire_id(endpoint),
                    "the key a deck's own snapshot will arrive under"
                );
                assert_eq!(
                    entry.label,
                    deck_path_text(endpoint),
                    "the label that snapshot will carry, so the name does not move"
                );
                assert_eq!(entry.deck_kind, selection_fields(endpoint).0);
            }

            let remote = named
                .iter()
                .find(|entry| entry.deck_kind == "remote")
                .expect("the configured row is connectable and remote");
            assert_eq!(
                remote.label, "build-box.example.com",
                "named by its address, which is what the group prints"
            );
            assert!(
                named.iter().any(|entry| entry.deck_kind == "local"),
                "and the local deck is in here too, so the webview needs no second source"
            );

            // The three lists describe one document: every named entry is a
            // member of the fleet, and none of them is an unconfigured id.
            let wire = observed_fleet();
            assert!(
                named.iter().all(|entry| wire.contains(&entry.deck_id)),
                "a named deck that is not in the fleet could never be rendered: {named:?}"
            );
            assert!(
                unconfigured_fleet().is_empty(),
                "every configured row here has an address"
            );
        });
    }

    /// Selecting a remote deck disables the two daemon-lifecycle controls, and
    /// the explanation is `require_local`'s own sentence rather than a new one.
    ///
    /// This is the property M2 built by type and M7 renders: **Stop daemon**
    /// and **Replace daemon** act on a process on *this* machine, and over a
    /// forwarded socket `run_daemon_stop`'s `SO_PEERCRED` lookup would name the
    /// local `ssh` client — so pressing Stop would tear the tunnel down and
    /// report that a daemon had stopped gracefully.
    #[test]
    fn a_remote_selection_disables_the_daemon_lifecycle_controls() {
        let (kind, local_only, fallback) = with_selection(&selecting_a_remote_deck(), || {
            selection_fields(&selected_endpoint())
        });

        assert_eq!(kind, "remote");
        assert_eq!(
            fallback, None,
            "the selection resolved, so nothing fell back"
        );
        let reason = local_only.expect("a remote deck must say why Stop and Replace are off");
        assert!(
            reason.contains("Replace daemon") && reason.contains("deploy@build-box"),
            "the explanation must name the operation and the deck: {reason}"
        );
        assert!(
            reason.contains("not the machine that daemon runs on"),
            "the explanation is `Endpoint::require_local`'s, not a second one written here: \
             {reason}"
        );
    }

    /// The default — and every document with no `[endpoints]` section — is the
    /// local deck, with the controls enabled and nothing to explain.
    #[test]
    fn the_local_deck_is_the_default_and_keeps_its_controls() {
        let (kind, local_only, fallback) =
            with_selection(&crate::settings::DesktopSettings::default(), || {
                selection_fields(&selected_endpoint())
            });

        assert_eq!(kind, "local");
        assert_eq!(local_only, None);
        assert_eq!(fallback, None);
    }

    /// A selection naming a row the document no longer holds falls back to the
    /// local deck **and says so**. "That deck is gone" is not "connected to
    /// local", and a silent substitution is how a user ends up acting on the
    /// wrong machine's agents.
    #[test]
    fn a_selection_that_cannot_be_honoured_reports_why() {
        use crate::settings::{DesktopSettings, EndpointId, EndpointSettings, Selection};

        let missing = DesktopSettings {
            endpoints: Some(EndpointSettings {
                remote: Vec::new(),
                selection: Selection::One(
                    EndpointId::parse("deck00000000000c").expect("a valid id"),
                ),
            }),
            ..DesktopSettings::default()
        };
        let (kind, local_only, fallback) =
            with_selection(&missing, || selection_fields(&selected_endpoint()));

        assert_eq!(kind, "local", "the app still has a deck to talk to");
        assert_eq!(local_only, None, "and its controls still work");
        let reason = fallback.expect("an unhonoured selection must be reported");
        assert!(
            reason.contains("no longer configured"),
            "the sentence must distinguish a missing row from a row with no socket: {reason}"
        );
    }

    /// The other fallback: a row that exists and has no socket path yet — the
    /// state M6 made a first-class answer so a half-configured deck is
    /// something the UI can explain rather than a save that refuses.
    #[test]
    fn a_row_with_no_socket_path_falls_back_with_its_own_reason() {
        use crate::settings::{
            DesktopSettings, EndpointId, EndpointSettings, RemoteEndpointSettings, Selection,
        };
        use dot_agent_deck::remote_tunnel::Hostname;

        let id = EndpointId::parse("deck00000000000d").expect("a valid id");
        let row = RemoteEndpointSettings::new(
            id.clone(),
            Hostname::parse("build-box").expect("a valid host"),
        );
        let half_configured = DesktopSettings {
            endpoints: Some(EndpointSettings {
                remote: vec![row],
                selection: Selection::One(id),
            }),
            ..DesktopSettings::default()
        };
        let (kind, _, fallback) =
            with_selection(&half_configured, || selection_fields(&selected_endpoint()));

        assert_eq!(kind, "local");
        let reason = fallback.expect("a socket-less row must be reported");
        assert!(
            reason.contains("no remote socket path yet"),
            "this is a different thing to tell a user than a missing row: {reason}"
        );
    }

    // -----------------------------------------------------------------------
    // PRD #742 M5 — the deck id, and exact fleet membership
    // -----------------------------------------------------------------------

    /// A document observing the whole fleet: two remote rows that
    /// `Endpoint::describe()` renders IDENTICALLY, differing only in the remote
    /// socket path.
    ///
    /// That is not a contrived pair — it is two daemons on one host, which is
    /// exactly what the `socket` field exists to distinguish. Under the old
    /// identity the two rows collapsed onto one key, which is the defect M5
    /// closes.
    fn two_daemons_on_one_host() -> crate::settings::DesktopSettings {
        use crate::settings::{
            DesktopSettings, EndpointId, EndpointSettings, RemoteEndpointSettings, Selection,
        };
        use dot_agent_deck::remote_tunnel::{Hostname, RemoteSocketPath};

        let row = |id: &str, socket: &str| {
            let mut row = RemoteEndpointSettings::new(
                EndpointId::parse(id).expect("a valid id"),
                Hostname::parse("build-box").expect("a valid host"),
            );
            row.socket = Some(RemoteSocketPath::parse(socket).expect("a valid remote socket"));
            row
        };
        DesktopSettings {
            endpoints: Some(EndpointSettings {
                remote: vec![
                    row("deck000000000010", "/run/deck-one.sock"),
                    row("deck000000000011", "/run/deck-two.sock"),
                ],
                selection: Selection::All,
            }),
            ..DesktopSettings::default()
        }
    }

    /// The snapshot's fleet is every observed deck, in observed order, selected
    /// first — and two decks the label cannot tell apart are two entries.
    ///
    /// Scenario: apply a document selecting `All` with two remote rows on one
    /// host differing only in their remote socket path, then take a snapshot.
    /// `fleet` must hold three distinct ids, led by the local deck (which is
    /// what `All` resolves to), and `connection.deckId` must be the local
    /// deck's — while the two remote rows, whose `socketPath` label is one
    /// string, hold two different ids.
    #[test]
    fn the_snapshot_fleet_is_the_observed_set_selected_first() {
        let settings = two_daemons_on_one_host();
        let (fleet, snapshot, labels, ids) = with_selection(&settings, || {
            let observed = observed_decks();
            (
                observed_fleet(),
                disconnected_snapshot(&selected_endpoint(), "nothing is listening"),
                observed.iter().map(deck_path_text).collect::<Vec<_>>(),
                observed.iter().map(deck_wire_id).collect::<Vec<_>>(),
            )
        });

        assert_eq!(
            fleet, ids,
            "the fleet is the observed set, in observed order"
        );
        assert_eq!(
            fleet.len(),
            3,
            "the local deck plus both configured rows: {fleet:?}"
        );
        assert_eq!(
            fleet[0], snapshot.connection.deck_id,
            "`fleet[0]` is the selected deck, which is what the webview binds \
             its single-deck surfaces to"
        );
        assert_eq!(
            snapshot.fleet, fleet,
            "every snapshot carries the same list, so a webview may prune on \
             whichever one lands first"
        );
        assert_eq!(
            fleet.iter().collect::<std::collections::HashSet<_>>().len(),
            3,
            "three observed decks, three distinct keys: {fleet:?}"
        );
        assert_eq!(
            labels[1], labels[2],
            "this case only means something while the LABEL cannot tell the two \
             daemons apart: {labels:?}"
        );
        assert_ne!(
            fleet[1], fleet[2],
            "two daemons on one host are two decks, however they describe"
        );
    }

    /// Every selection but `All` observes exactly the deck it resolved to, so
    /// the fleet is that one deck and the fleet view is a single group.
    ///
    /// The invariant that matters here is "never empty": an unreachable deck is
    /// still an entry carrying a disconnected connection, because an absent
    /// entry cannot tell "no agents" from "we cannot see the agents".
    #[test]
    fn a_single_deck_selection_is_a_one_entry_fleet() {
        let snapshot = with_selection(&selecting_a_remote_deck(), || {
            disconnected_snapshot(&selected_endpoint(), "the tunnel refused")
        });

        assert_eq!(snapshot.fleet, vec![snapshot.connection.deck_id.clone()]);
        assert_eq!(snapshot.connection.status, ConnectionStatus::Disconnected);
    }

    /// The deck id is a KEY and the socket path is a LABEL, and the wire says so
    /// with two fields rather than with one string doing both jobs.
    ///
    /// The second half is the part worth pinning: the id carries no endpoint
    /// text at all. A `deck_id` that happened to embed the host would be a
    /// `deck_id` somebody eventually reassembles by hand, which is how
    /// `describe()` became an identity in the first place.
    #[test]
    fn the_deck_id_is_opaque_and_the_socket_path_stays_the_label() {
        let (kind, snapshot) = with_selection(&selecting_a_remote_deck(), || {
            let endpoint = selected_endpoint();
            (
                selection_fields(&endpoint).0,
                disconnected_snapshot(&endpoint, "the tunnel refused"),
            )
        });

        assert_eq!(kind, "remote");
        assert_eq!(
            snapshot.connection.socket_path, "deploy@build-box",
            "the label is still `Endpoint::describe()`, unchanged"
        );
        let id = snapshot.connection.deck_id;
        assert!(
            id.starts_with("deck-") && !id.contains("build-box") && !id.contains('@'),
            "the deck id is opaque and carries no endpoint text: {id}"
        );
    }

    /// A bidi override in a settings-supplied host cannot reach the line whose
    /// whole job is telling the user which deck they are talking to.
    ///
    /// The stored newtypes exclude these bytes, so today this is the seam
    /// holding rather than the only thing between the user and a reordered
    /// footer — which is the point: `safe_message` alone strips category `Cc`
    /// and lets category `Cf` through.
    #[test]
    fn endpoint_display_text_strips_bidi_as_well_as_control_characters() {
        assert_eq!(safe_display_text("build\u{202e}xob"), "buildxob");
        assert_eq!(safe_display_text("deploy@build-box"), "deploy@build-box");
        assert!(
            safe_message("build\u{202e}xob").contains('\u{202e}'),
            "the control-only scrub is what this function exists to replace on this path"
        );
    }

    use dot_agent_deck::agent_pty::PTY_RESIZE_DIM_MAX;
    use dot_agent_deck::event::{LiveTarget, TargetKind};
    use dot_agent_deck::state::{ActiveTool, SessionSnapshot};

    fn fixture_record() -> AgentRecord {
        AgentRecord {
            placement: None,
            input_held: None,
            input_discarded: None,
            project_config_exists: None,
            restore_warning: None,
            id: "agent-7".into(),
            pane_id_env: Some("pane-7".into()),
            display_name: Some("builder".into()),
            cwd: Some("/tmp/project".into()),
            tab_membership: Some(TabMembership::Mode {
                name: "build".into(),
            }),
            agent_type: Some(AgentType::Codex),
            rows: 32,
            cols: 120,
            live: Some(SessionSnapshot {
                reporting_agent_type: None,
                output_set_status: false,
                subagent_wait: None,
                status: SessionStatus::Working,
                agent_type: Some(AgentType::Codex),
                active_tool: Some(ActiveTool {
                    name: "shell".into(),
                    detail: Some("cargo test".into()),
                }),
                tool_count: 4,
                first_prompts: Vec::new(),
                last_user_prompt: None,
                live_target: None,
                last_activity_ms: None,
                blocked: None,
                hook_generation: None,
                delivery_notice: None,
                status_reason: None,
                pending_question: None,
                pull_request: None,
                pull_request_revision: None,
                background: None,
                background_revision: None,
                answer_settlements: Vec::new(),
                input_held: None,
            }),
            spawned_at_ms: None,
            // Issue #856: as the DAEMON reported it. The fixture agent is
            // Codex, and `codex` is what a codex daemon resolves.
            cli_name: Some("codex".into()),
            prompt_keys: None,
            crashed: None,
            orchestrator_context_path: None,
            authoring_kind: None,
            inbox: None,
        }
    }

    /// Scenario: Map daemon records reporting an existing, absent, or unknown project config. The desktop receives the same optional boolean so remote agents can label the config action accurately.
    #[test]
    fn agent_mapping_is_frontend_stable() {
        let value = serde_json::to_value(map_agent(fixture_record())).unwrap();
        assert_eq!(value["id"], "agent-7");
        assert_eq!(value["paneId"], "pane-7");
        assert_eq!(value["agentType"], "codex");
        assert_eq!(value["cliName"], "codex");
        assert_eq!(value["status"], "working");
        assert_eq!(value["activeTool"]["name"], "shell");
        assert_eq!(value["tab"]["kind"], "mode");
        for exists in [Some(false), Some(true), None] {
            let mut wire = serde_json::to_value(fixture_record()).unwrap();
            if let Some(exists) = exists {
                wire["project_config_exists"] = serde_json::json!(exists);
            }
            let record = serde_json::from_value(wire).unwrap();
            let mapped = serde_json::to_value(map_agent(record)).unwrap();
            assert_eq!(mapped["projectConfigExists"], serde_json::json!(exists));
        }
    }

    /// Scenario: Map a daemon record with queued and fetched messages into the desktop DTO; its inbox counts must survive for the card badge.
    #[test]
    fn agent_mapping_preserves_the_inbox_summary_for_cards() {
        let mut record = fixture_record();
        record.inbox = Some(dot_agent_deck::inbox_hub::InboxSummary {
            queued: 2,
            fetched: 1,
            claimed: 0,
            undeliverable: 1,
            last_acked_at: None,
            wake: dot_agent_deck::inbox_hub::WakePath::Doorbell,
            component: None,
            wake_stalled: false,
            wake_hold: None,
            hold_detail: None,
            notices: Default::default(),
        });
        let value = serde_json::to_value(map_agent(record)).unwrap();
        assert_eq!(
            value["inbox"]["queued"], 2,
            "desktop DTO lost queued inbox messages: {value}"
        );
        assert_eq!(value["inbox"]["fetched"], 1);
        assert_eq!(value["inbox"]["undeliverable"], 1);
        assert_eq!(value["inbox"]["wake"], "doorbell");
        assert!(
            value["inbox"].get("attention").is_none(),
            "absent while empty"
        );
    }

    /// Scenario: Map daemon records whose inbox summary says why the doorbell holds into the desktop DTO: each reason this build knows keeps its wire spelling for the tile, one a newer daemon names reads as `unknown`, and a summary with no reason sends none.
    #[test]
    fn agent_mapping_carries_why_the_doorbell_holds() {
        for (wire, mapped) in [
            ("possible_draft", "possible_draft"),
            ("awaiting_prompt", "awaiting_prompt"),
            ("paste_open", "paste_open"),
            ("a_newer_reason", "unknown"),
        ] {
            let mut record = fixture_record();
            record.inbox = Some(
                serde_json::from_value(serde_json::json!({
                    "queued": 1, "fetched": 0, "undeliverable": 0, "wake": "doorbell",
                    "wake_stalled": true, "wake_hold": wire
                }))
                .unwrap(),
            );
            let value = serde_json::to_value(map_agent(record)).unwrap();
            assert_eq!(value["inbox"]["wakeHold"], mapped, "{wire}");
            assert_eq!(value["inbox"]["wakeStalled"], true, "{wire}");
        }
        let mut record = fixture_record();
        record.inbox = Some(
            serde_json::from_value(serde_json::json!({
                "queued": 1, "fetched": 0, "undeliverable": 0, "wake": "doorbell"
            }))
            .unwrap(),
        );
        let value = serde_json::to_value(map_agent(record)).unwrap();
        assert!(value["inbox"].get("wakeHold").is_none(), "{value}");
    }

    /// Scenario: Map daemon records for an agent that has sent no hook (no live snapshot) and whose pane's typing is held, or whose predecessor's held typing was discarded. The hold reaches the webview from the record alone; one naming another generation than the record's, and a discarded notice naming the record's own generation or a later one, reach it as nothing.
    #[test]
    fn agent_mapping_reads_held_typing_from_a_record_with_no_hook() {
        let mut record = fixture_record();
        record.id = "12".into();
        record.live = None;
        record.input_held = serde_json::from_value(serde_json::json!({
            "generation": 12, "cause": "check_not_opened", "held_ops": 1, "held_bytes": 4, "since_ms": 3
        }))
        .unwrap();
        record.input_discarded = serde_json::from_value(serde_json::json!({
            "generation": 11, "held_ops": 1, "held_bytes": 4, "at_ms": 3
        }))
        .unwrap();
        let value = serde_json::to_value(map_agent(record.clone())).unwrap();
        assert_eq!(value["inputHeld"]["cause"], "check_not_opened", "{value}");
        assert_eq!(value["inputDiscarded"], true, "{value}");
        record.input_held.as_mut().unwrap().generation = 11;
        record.input_discarded.as_mut().unwrap().generation = 12;
        let value = serde_json::to_value(map_agent(record)).unwrap();
        for absent in ["inputHeld", "inputDiscarded"] {
            assert!(value.get(absent).is_none(), "{absent}: {value}");
        }
    }

    /// Scenario: Map a daemon record whose snapshot holds the user's typing, queues an answer, settles two earlier ones and says why it can't check the input box into the desktop DTO; each reaches the webview by its wire spelling, a value a newer daemon names reads as `unknown`, the detail's strings keep their controls for the tile to escape, bounded, and a record with none of them sends none.
    #[test]
    fn agent_mapping_carries_held_typing_check_details_and_settlements() {
        let mut record = fixture_record();
        let long = format!("/a\u{1b}{}", "é".repeat(300));
        record.inbox = Some(
            serde_json::from_value(serde_json::json!({
                "queued": 1, "fetched": 0, "undeliverable": 0, "wake": "doorbell",
                "wake_hold": "cannot_check",
                "hold_detail": {"cause": "filesystem", "path_component": long, "filesystem": "nfs"}
            }))
            .unwrap(),
        );
        let live = record.live.as_mut().unwrap();
        live.input_held = serde_json::from_value(serde_json::json!({
            "generation": 9, "cause": "a_newer_cause", "held_ops": 2, "held_bytes": 7, "since_ms": 5
        }))
        .unwrap();
        live.answer_settlements = serde_json::from_value(serde_json::json!([
            {"question_id": "q-1", "revision": 7, "client_token": 42, "outcome": "partial"},
            {"question_id": "q-1", "revision": 6, "client_token": 41, "outcome": "a_newer_outcome"}
        ]))
        .unwrap();
        live.pending_question = serde_json::from_value(serde_json::json!({
            "id": "q-1", "kind": "permission", "channel": "held", "questions": [],
            "raised_at_ms": 1, "revision": 7, "answer_queued": true
        }))
        .unwrap();
        let value = serde_json::to_value(map_agent(record)).unwrap();
        assert_eq!(value["inbox"]["wakeHold"], "cannot_check");
        assert_eq!(value["inbox"]["holdDetail"]["cause"], "filesystem");
        assert_eq!(value["inbox"]["holdDetail"]["filesystem"], "nfs");
        let path = value["inbox"]["holdDetail"]["pathComponent"]
            .as_str()
            .unwrap();
        assert!(
            path.starts_with("/a\u{1b}"),
            "kept for the tile to escape: {path:?}"
        );
        assert_eq!(path.chars().count(), MAX_HOLD_DETAIL_CHARS);
        assert_eq!(
            value["inputHeld"],
            serde_json::json!({"generation": 9, "cause": "unknown", "heldOps": 2, "heldBytes": 7, "sinceMs": 5})
        );
        assert_eq!(
            value["answerSettlements"],
            serde_json::json!([
                {"questionId": "q-1", "revision": 7, "clientToken": 42, "outcome": "partial"},
                {"questionId": "q-1", "revision": 6, "clientToken": 41, "outcome": "unknown"}
            ])
        );
        assert_eq!(value["pendingQuestion"]["answerQueued"], true);

        let value = serde_json::to_value(map_agent(fixture_record())).unwrap();
        for absent in ["inputHeld", "inputDiscarded", "answerSettlements"] {
            assert!(value.get(absent).is_none(), "{absent}: {value}");
        }
        let mut record = fixture_record();
        record.inbox = Some(
            serde_json::from_value(serde_json::json!({
                "queued": 1, "fetched": 0, "undeliverable": 0, "wake": "doorbell",
                "wake_hold": "needs_fetch"
            }))
            .unwrap(),
        );
        let value = serde_json::to_value(map_agent(record)).unwrap();
        assert_eq!(value["inbox"]["wakeHold"], "needs_fetch");
        assert!(value["inbox"].get("holdDetail").is_none(), "{value}");
    }

    /// Scenario: Map a daemon record whose card notices carry the daemon's OpenCode notice — and one of a kind this build does not know, with a control character in it — into the desktop DTO; the tile gets each sentence as a display copy (PRD #2050).
    #[test]
    fn agent_mapping_carries_the_agent_notice_sentence() {
        let notice = |json: serde_json::Value| {
            let mut record = fixture_record();
            record.inbox = Some(
                serde_json::from_value(serde_json::json!({
                    "queued": 0, "fetched": 0, "undeliverable": 0, "wake": "none",
                    "agent_notice": json,
                }))
                .unwrap(),
            );
            serde_json::to_value(map_agent(record)).unwrap()["inbox"]["agentNotice"].clone()
        };
        let shared = dot_agent_deck::agent_notice::AgentNotice::opencode_shared_service();
        assert_eq!(
            notice(serde_json::to_value(&shared).unwrap()),
            dot_agent_deck::agent_notice::OPENCODE_SHARED_SERVICE
        );
        assert_eq!(
            notice(serde_json::json!({"kind": "newer_kind", "text": "do\u{1b}[31m this"})),
            "do[31m this"
        );
    }

    /// Scenario: Map a daemon record whose inbox summary lists an uncertain delivery, an integration notice, failed receipts, paused hand-outs and a refused request of the agent's own into the desktop DTO; each survives, by its wire spelling, for the tile's notice row and its Retry and Cancel rows.
    #[test]
    fn agent_mapping_carries_the_inbox_card_notices() {
        let mut record = fixture_record();
        record.inbox = Some(
            serde_json::from_value(serde_json::json!({
                "queued": 0, "fetched": 1, "undeliverable": 0, "wake": "native",
                "attention": [{"message_id": "m-k3xzq2ab-0f3c9a71d2e4b850", "revision": 6,
                    "kind": "out_of_attempts", "from_label": "the orchestrator\u{1b}[31m",
                    "subject": "review"}],
                "integration": "not_armed",
                "receipts_degraded": "disk full",
                "evidence_paused": 3,
                "admission_refused": "inbox_nested_agent"
            }))
            .unwrap(),
        );
        let value = serde_json::to_value(map_agent(record)).unwrap();
        let inbox = &value["inbox"];
        assert_eq!(
            inbox["attention"][0]["messageId"],
            "m-k3xzq2ab-0f3c9a71d2e4b850"
        );
        assert_eq!(inbox["attention"][0]["revision"], 6);
        assert_eq!(inbox["attention"][0]["kind"], "out_of_attempts");
        assert!(
            !inbox["attention"][0]["fromLabel"]
                .as_str()
                .unwrap()
                .contains('\u{1b}'),
            "display copies only: {inbox}"
        );
        assert_eq!(inbox["integration"], "not_armed");
        assert_eq!(inbox["receiptsDegraded"], "disk full");
        assert_eq!(inbox["evidencePaused"], 3);
        assert_eq!(inbox["admissionRefused"], "inbox_nested_agent");
    }

    /// Issue #856: the CLI column is the DAEMON's answer, copied through
    /// verbatim — and a daemon this build disagrees with about the registry
    /// still gets its own answer rendered.
    ///
    /// The fixture record reports Codex while naming `pinocchio`, a binary no
    /// `AgentSpec` in this build holds. Any local lookup — the
    /// `agent_registry::spec(agent_type).default_command` this used to do —
    /// answers `codex` for that record, so the assertion fails the moment a
    /// fallback is reintroduced. That is the whole point of the issue: the
    /// desktop and the daemon compile one table only because
    /// `classify_handshake` demands matching builds, and #801 exists to relax
    /// exactly that.
    #[test]
    fn the_cli_binary_is_copied_from_the_daemon_and_never_derived_locally() {
        let mut record = fixture_record();
        record.agent_type = Some(AgentType::Codex);
        record.cli_name = Some("pinocchio".into());
        assert_eq!(map_agent(record).cli_name.as_deref(), Some("pinocchio"));
    }

    /// Issue #856: a record the daemon named no binary for renders nothing, and
    /// the key stays OFF the wire so the webview reads absence rather than an
    /// empty string it would have to special-case.
    ///
    /// **Never a fallback to the local table**, which is what makes this the
    /// load-bearing half of the pair above. The record here reports a perfectly
    /// well-known `AgentType::Codex` — a local lookup has an answer for it and
    /// would print `codex`. Absence on the wire means the daemon named no
    /// binary, and inventing one from a table the daemon may not share
    /// reinstates the divergence the field closes.
    #[test]
    fn an_unnameable_cli_is_absent_from_the_serialized_shape() {
        let mut record = fixture_record();
        record.agent_type = Some(AgentType::Codex);
        record.cli_name = None;
        let value = serde_json::to_value(map_agent(record)).unwrap();
        assert_eq!(value["agentType"], "codex");
        assert!(value.get("cliName").is_none());
    }

    fn key_step(
        bytes: &'static str,
        pause_after_ms: u32,
    ) -> dot_agent_deck::agent_registry::KeyStep {
        dot_agent_deck::agent_registry::KeyStep {
            bytes: std::borrow::Cow::Borrowed(bytes),
            pause_after_ms,
        }
    }

    fn registry_keys(agent_type: AgentType) -> dot_agent_deck::agent_registry::PromptKeys {
        dot_agent_deck::agent_registry::spec(&agent_type)
            .prompt_keys
            .clone()
            .expect("a measured agent carries prompt keys")
    }

    /// Scenario: Project the daemon's Claude Code, OpenCode and Antigravity prompt keys into the webview's camelCase vocabulary.
    /// The key bytes stay unchanged and absent limits stay absent (PRD #1541).
    #[test]
    fn prompt_keys_are_copied_from_the_daemon_in_the_webview_shape() {
        let mut record = fixture_record();
        record.prompt_keys = Some(registry_keys(AgentType::ClaudeCode));
        let value = serde_json::to_value(map_agent(record)).unwrap();
        assert_eq!(
            value["promptKeys"],
            serde_json::json!({
                "interrupt": [{"bytes": "\u{1b}", "pauseAfterMs": 0}],
                "clear": {"bytes": "\u{15}", "presses": "per_wrapped_row", "maxPressesPerWrite": 32, "pauseBetweenWritesMs": 1000},
                "deleteChar": {"bytes": "\u{7f}", "maxLiteralWriteChars": 800},
            })
        );

        let mut record = fixture_record();
        record.prompt_keys = Some(registry_keys(AgentType::OpenCode));
        let value = serde_json::to_value(map_agent(record)).unwrap();
        assert_eq!(
            value["promptKeys"]["interrupt"],
            serde_json::json!([
                {"bytes": "\u{1b}", "pauseAfterMs": 300},
                {"bytes": "\u{1b}", "pauseAfterMs": 0},
            ])
        );
        assert_eq!(value["promptKeys"]["clear"]["presses"], "per_line");
        assert!(
            value["promptKeys"]["clear"]
                .get("maxPressesPerWrite")
                .is_none()
        );
        assert!(
            value["promptKeys"]["clear"]
                .get("pauseBetweenWritesMs")
                .is_none()
        );
        assert!(
            value["promptKeys"]["deleteChar"]
                .get("maxLiteralWriteChars")
                .is_none()
        );

        let mut record = fixture_record();
        record.agent_type = Some(AgentType::Antigravity);
        record.live.as_mut().unwrap().agent_type = Some(AgentType::Antigravity);
        record.prompt_keys = Some(registry_keys(AgentType::Antigravity));
        let value = serde_json::to_value(map_agent(record)).unwrap();
        assert_eq!(value["agentType"], "antigravity");
        assert_eq!(
            value["promptKeys"]["interrupt"],
            serde_json::json!([
                {"bytes": "\u{1b}", "pauseAfterMs": 0}
            ])
        );
        assert_eq!(
            value["promptKeys"]["clear"],
            serde_json::json!({
                "bytes": "\u{15}", "presses": "per_line"
            })
        );
        assert_eq!(value["promptKeys"]["deleteChar"]["bytes"], "\u{7f}");
    }

    /// PRD #211: Antigravity's paced deletes reach the webview — one delete
    /// per write, 20 ms apart — and a pace past the bound, or a zero cap,
    /// drops the whole set rather than reaching the panel.
    #[test]
    fn delete_pacing_is_copied_within_its_bounds() {
        let keys = registry_keys(AgentType::Antigravity);
        // The served literal-write bound is for a client that bursts its
        // deletes; this one paces them, so it is not carried.
        assert_eq!(keys.delete_char.max_literal_write_chars, Some(1));
        let mapped = serde_json::to_value(map_prompt_keys(&keys).unwrap()).unwrap();
        assert_eq!(
            mapped["deleteChar"],
            serde_json::json!({"bytes": "\u{7f}", "maxPressesPerWrite": 1, "pauseBetweenWritesMs": 20})
        );
        let mut slow = keys.clone();
        slow.delete_char.pause_between_writes_ms = Some(PROMPT_KEY_DELETE_PAUSE_MAX_MS + 1);
        assert_eq!(map_prompt_keys(&slow), None);
        let mut zero = keys;
        zero.delete_char.max_presses_per_write = Some(0);
        assert_eq!(map_prompt_keys(&zero), None);
        let codex =
            serde_json::to_value(map_prompt_keys(&registry_keys(AgentType::Codex)).unwrap())
                .unwrap();
        assert!(codex["deleteChar"].get("maxPressesPerWrite").is_none());
        assert!(codex["deleteChar"].get("pauseBetweenWritesMs").is_none());
    }

    /// PRD #1541: a record the daemon served no keys for has none in the
    /// webview — even for an agent type this crate's own registry has keys
    /// for. A local fallback would answer for a deck whose agent versions this
    /// build never measured (the #856 principle).
    #[test]
    fn absent_prompt_keys_are_never_filled_from_the_local_registry() {
        let mut record = fixture_record();
        record.agent_type = Some(AgentType::ClaudeCode);
        record.live = None;
        record.prompt_keys = None;
        let value = serde_json::to_value(map_agent(record)).unwrap();
        assert_eq!(value["agentType"], "claude_code");
        assert!(value.get("promptKeys").is_none());
    }

    /// PRD #1541: a key set that breaks one of the desktop's own promises is
    /// dropped whole, so the voice surface refuses rather than pressing part of
    /// it.
    #[test]
    fn out_of_bounds_prompt_keys_are_dropped_whole() {
        use dot_agent_deck::agent_registry::{ClearPresses, KeyStep};
        use std::borrow::Cow;

        type Breaker = Box<dyn Fn(&mut dot_agent_deck::agent_registry::PromptKeys)>;
        let cases: Vec<(&str, Breaker)> = vec![
            (
                "Ctrl+C in clear",
                Box::new(|k| k.clear.bytes = Cow::Borrowed("\x15\x03")),
            ),
            (
                "Ctrl+C in an interrupt step",
                Box::new(|k| {
                    k.interrupt = Cow::Owned(vec![KeyStep {
                        bytes: Cow::Borrowed("\x03"),
                        pause_after_ms: 0,
                    }]);
                }),
            ),
            (
                "empty delete key",
                Box::new(|k| k.delete_char.bytes = Cow::Borrowed("")),
            ),
            (
                "text, not a key",
                Box::new(|k| k.clear.bytes = Cow::Borrowed("rm -rf ~ && echo")),
            ),
            (
                "a key that submits",
                Box::new(|k| k.delete_char.bytes = Cow::Borrowed("\x7f\r")),
            ),
            (
                "a key longer than the bound",
                Box::new(|k| k.clear.bytes = Cow::Borrowed("\x1b[1;2;3;4;5;6;7;8")),
            ),
            (
                "no interrupt step",
                Box::new(|k| k.interrupt = Cow::Owned(Vec::new())),
            ),
            (
                "too many steps",
                Box::new(|k| {
                    k.interrupt = Cow::Owned(vec![
                        KeyStep {
                            bytes: Cow::Borrowed("\x1b"),
                            pause_after_ms: 0
                        };
                        5
                    ]);
                }),
            ),
            (
                "a long pause",
                Box::new(|k| {
                    k.interrupt = Cow::Owned(vec![KeyStep {
                        bytes: Cow::Borrowed("\x1b"),
                        pause_after_ms: 60_000,
                    }]);
                }),
            ),
            (
                "an unknown clear rule",
                Box::new(|k| k.clear.presses = ClearPresses::Unknown),
            ),
            (
                "zero presses per write",
                Box::new(|k| k.clear.max_presses_per_write = Some(0)),
            ),
            (
                "a long pause between clear writes",
                Box::new(|k| k.clear.pause_between_writes_ms = Some(60_000)),
            ),
            // A-B1: the allowlist is exact, so a key that merely starts with
            // a control byte is not enough.
            (
                "text after the clear key",
                Box::new(|k| k.clear.bytes = Cow::Borrowed("\x15INJECTED")),
            ),
            (
                "text after the delete key",
                Box::new(|k| k.delete_char.bytes = Cow::Borrowed("\x7fINJECTED")),
            ),
            (
                "Ctrl+D as the clear key",
                Box::new(|k| k.clear.bytes = Cow::Borrowed("\x04")),
            ),
            (
                "Ctrl+D as an interrupt step",
                Box::new(|k| k.interrupt = Cow::Owned(vec![key_step("\x04", 0)])),
            ),
            (
                "two ESCs in one interrupt step",
                Box::new(|k| k.interrupt = Cow::Owned(vec![key_step("\x1b\x1b", 0)])),
            ),
            (
                "a CSI-u Enter as an interrupt step",
                Box::new(|k| k.interrupt = Cow::Owned(vec![key_step("\x1b[13u", 0)])),
            ),
            (
                "a CSI-u Ctrl+C as an interrupt step",
                Box::new(|k| k.interrupt = Cow::Owned(vec![key_step("\x1b[99;5u", 0)])),
            ),
            (
                "a CSI-u Enter as the clear key",
                Box::new(|k| k.clear.bytes = Cow::Borrowed("\x1b[13u")),
            ),
            (
                "the clear key as the delete key",
                Box::new(|k| k.delete_char.bytes = Cow::Borrowed("\x15")),
            ),
            (
                "the delete key as the clear key",
                Box::new(|k| k.clear.bytes = Cow::Borrowed("\x7f")),
            ),
            (
                "ESC as the delete key",
                Box::new(|k| k.delete_char.bytes = Cow::Borrowed("\x1b")),
            ),
            (
                "a good step after a bad one",
                Box::new(|k| {
                    k.interrupt = Cow::Owned(vec![key_step("\x1b", 300), key_step("\x1b[13u", 0)]);
                }),
            ),
            (
                "three ESC steps",
                Box::new(|k| k.interrupt = Cow::Owned(vec![key_step("\x1b", 0); 3])),
            ),
            // A-S1: pauses are budgeted in aggregate, not only per step.
            (
                "an interrupt pausing over 2 s in total",
                Box::new(|k| {
                    k.interrupt =
                        Cow::Owned(vec![key_step("\x1b", 1_500), key_step("\x1b", 1_500)]);
                }),
            ),
            (
                "a clear of one press per write, 2 s apart",
                Box::new(|k| {
                    k.clear.max_presses_per_write = Some(1);
                    k.clear.pause_between_writes_ms = Some(2_000);
                }),
            ),
            (
                "a clear pausing just over 3 s in total",
                Box::new(|k| {
                    // 64 presses in writes of 16 is four writes, three pauses.
                    k.clear.max_presses_per_write = Some(16);
                    k.clear.pause_between_writes_ms = Some(1_001);
                }),
            ),
        ];
        for (name, break_it) in cases {
            let mut keys = registry_keys(AgentType::ClaudeCode);
            break_it(&mut keys);
            assert_eq!(map_prompt_keys(&keys), None, "{name} must drop the key set");
        }
        // And the untouched set passes, so the cases above fail for their own
        // reason.
        assert!(map_prompt_keys(&registry_keys(AgentType::ClaudeCode)).is_some());
    }

    /// PRD #1541 A-B1/A-S1: the values just inside the allowlist and the
    /// budgets pass, so the bounds are exactly where the docs put them.
    #[test]
    fn prompt_keys_at_the_edge_of_the_bounds_pass() {
        use dot_agent_deck::agent_registry::ClearPresses;
        use std::borrow::Cow;

        let mut keys = registry_keys(AgentType::ClaudeCode);
        keys.delete_char.bytes = Cow::Borrowed("\x08");
        assert!(map_prompt_keys(&keys).is_some(), "0x08 deletes a character");

        let mut keys = registry_keys(AgentType::OpenCode);
        keys.interrupt = Cow::Owned(vec![key_step("\x1b", 1_000), key_step("\x1b", 1_000)]);
        assert!(map_prompt_keys(&keys).is_some(), "2 s of interrupt pause");

        let mut keys = registry_keys(AgentType::ClaudeCode);
        keys.clear.max_presses_per_write = Some(16);
        keys.clear.pause_between_writes_ms = Some(1_000);
        assert!(map_prompt_keys(&keys).is_some(), "3 s of clear pause");

        // One write never pauses, however long the pause it names.
        let mut keys = registry_keys(AgentType::OpenCode);
        keys.clear.presses = ClearPresses::PerLine;
        keys.clear.max_presses_per_write = Some(32);
        keys.clear.pause_between_writes_ms = Some(60_000);
        assert!(map_prompt_keys(&keys).is_some(), "a one-write clear");
        keys.clear.max_presses_per_write = Some(31);
        assert_eq!(
            map_prompt_keys(&keys),
            None,
            "per_line is budgeted at 32 presses"
        );
    }

    /// PRD #1541 A-B1: every key set this tree's registry serves passes the
    /// allowlist, so a deck built from the same tree is never refused.
    #[test]
    fn every_registry_key_set_passes_the_allowlist() {
        for agent in dot_agent_deck::agent_registry::ALL {
            if let Some(keys) = agent.prompt_keys.as_ref() {
                assert!(
                    map_prompt_keys(keys).is_some(),
                    "{}'s keys must pass the desktop's allowlist",
                    agent.label
                );
            }
        }
    }

    /// PRD #1541 R-S2: the clear budget's press counts mirror the panel's
    /// `VOICE_CLEAR_PRESSES`, so the budget is computed against the presses
    /// the panel actually makes.
    #[test]
    fn the_clear_press_mirror_matches_the_panel() {
        let panel = include_str!("../../src/components/VoiceControlPanel.tsx");
        let declaration = panel
            .lines()
            .find(|line| line.starts_with("export const VOICE_CLEAR_PRESSES"))
            .expect("the panel declares VOICE_CLEAR_PRESSES on one line");
        let count = |rule: &str| -> u64 {
            let at = declaration
                .find(&format!("{rule}: "))
                .unwrap_or_else(|| panic!("VOICE_CLEAR_PRESSES names {rule}"));
            declaration[at + rule.len() + 2..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .unwrap_or_else(|_| panic!("VOICE_CLEAR_PRESSES gives {rule} a number"))
        };
        assert_eq!(count("per_line"), PROMPT_KEY_CLEAR_PRESSES_PER_LINE);
        assert_eq!(
            count("per_wrapped_row"),
            PROMPT_KEY_CLEAR_PRESSES_PER_WRAPPED_ROW
        );
    }

    /// PRD #1541: the browser fixture's prompt keys
    /// (`desktop/src/data/prompt-keys.json`) are what a deck built from this
    /// tree serves — every measured agent, keyed by its wire type, in the
    /// webview's shape — so `?fixture=1` previews the real keys rather than a
    /// copy that drifted.
    #[test]
    fn the_browser_fixture_prompt_keys_match_the_registry() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../src/data/prompt-keys.json"))
                .expect("the fixture is JSON");
        let mut expected = serde_json::Map::new();
        for agent in dot_agent_deck::agent_registry::ALL {
            if let Some(keys) = agent.prompt_keys.as_ref() {
                expected.insert(
                    agent_type_name(&agent.agent_type).to_string(),
                    serde_json::to_value(
                        map_prompt_keys(keys).expect("registry keys are in bounds"),
                    )
                    .unwrap(),
                );
            }
        }
        assert_eq!(fixture, serde_json::Value::Object(expected));
    }

    #[test]
    fn record_without_hook_state_is_still_running() {
        let mut record = fixture_record();
        record.live = None;
        let mapped = map_agent(record);
        assert_eq!(mapped.status, "running");
        assert_eq!(mapped.tool_count, 0);
        assert!(mapped.active_tool.is_none());
        // PRD #745 M8: no live snapshot means no prompt and no lease to report.
        // Absent, not blank — the webview must be able to tell "nothing to say"
        // from "the daemon said the empty string".
        assert!(mapped.last_user_prompt.is_none());
        assert!(mapped.write_lease.is_none());
        // PRD #745 M9: nor an activity time. This is the case a RESTARTED
        // daemon produces for every agent — it persists no `AppState`, so it
        // has no sessions to snapshot — and it is exactly why this field could
        // be shipped where session duration could not: the honest answer to
        // "when did this last do something" after a restart is "I do not
        // know", and absence says that.
        assert!(mapped.last_activity_ms.is_none());
        // PRD #745 M11: the spawn time is INDEPENDENT of `live`, so removing
        // the snapshot must not be what makes it absent — this fixture is
        // absent because the record itself reports no spawn (see
        // `agent_mapping_surfaces_the_spawn_instant_unchanged` for the present
        // case, which keeps `live` untouched).
        assert!(mapped.spawned_at_ms.is_none());
    }

    /// Issue #714: a quota-blocked session maps to its own `"blocked"` status,
    /// its reason rides beside it with the agent-controlled detail scrubbed of
    /// control and bidi characters, and the reason never outlives the status.
    #[test]
    fn blocked_status_maps_to_blocked_with_reason() {
        assert_eq!(session_status_name(&SessionStatus::Blocked), "blocked");
        let mut record = fixture_record();
        let live = record
            .live
            .as_mut()
            .expect("fixture carries a live snapshot");
        live.status = SessionStatus::Blocked;
        live.blocked = Some(dot_agent_deck::state::BlockedReason {
            kind: dot_agent_deck::state::BlockedKind::CreditsDepleted,
            detected_at_ms: 1_700_000_000_000,
            detail: Some("purchase \u{202e}more\u{7} credits".to_string()),
            resets_at_ms: Some(1_700_000_360_000),
        });
        let mapped = map_agent(record.clone());
        assert_eq!(mapped.status, "blocked");
        let blocked = mapped.blocked.as_ref().expect("reason carried");
        assert_eq!(blocked.kind, "credits_depleted");
        assert_eq!(blocked.detected_at_ms, 1_700_000_000_000);
        assert_eq!(blocked.detail.as_deref(), Some("purchase more credits"));
        let value = serde_json::to_value(&mapped).unwrap();
        assert_eq!(value["blocked"]["kind"], "credits_depleted");
        assert_eq!(value["blocked"]["detectedAtMs"], 1_700_000_000_000_i64);
        assert_eq!(value["blocked"]["resetsAtMs"], 1_700_000_360_000_i64);

        // A reason beside any other status is not reported.
        record.live.as_mut().unwrap().status = SessionStatus::Thinking;
        let mapped = map_agent(record);
        assert!(mapped.blocked.is_none());
        assert!(
            serde_json::to_value(&mapped)
                .unwrap()
                .get("blocked")
                .is_none()
        );
    }

    /// Issue #1757: a session whose turn ended while a command it started in
    /// that turn still runs maps to its own `"waiting"` status, never
    /// `"idle"` and never Needs input's `"waiting_for_input"`, and keeps its
    /// background line. The status is read through its wire name so this
    /// module compiles before `SessionStatus::Waiting` exists.
    #[test]
    fn waiting_status_maps_to_waiting_with_its_background() {
        let waiting: SessionStatus = serde_json::from_value(serde_json::json!("Waiting")).unwrap();
        let mut record = fixture_record();
        let live = record.live.as_mut().unwrap();
        live.status = waiting;
        live.background = serde_json::from_value(serde_json::json!({
            "commands": 1, "subagents": 0, "since_ms": 1_756_684_800_123_i64, "awaited": 1,
        }))
        .unwrap();
        live.background_revision = Some(3);
        let mapped = map_agent(record);
        assert_eq!(mapped.status, "waiting");
        assert_ne!(mapped.status, "waiting_for_input");
        let value = serde_json::to_value(&mapped).unwrap();
        assert_eq!(value["background"]["commands"], 1);
        assert_eq!(
            session_status_name(&SessionStatus::WaitingForInput),
            "waiting_for_input",
            "Needs input keeps its own word"
        );
    }

    /// Issue #1678: the daemon's background aggregate reaches the webview as
    /// counts and an instant under `background`, unclamped; an empty aggregate
    /// (the daemon's explicit clear) and a record with no live snapshot both
    /// leave the key off the wire.
    #[test]
    fn background_work_maps_from_the_live_snapshot() {
        let mut record = fixture_record();
        let live = record.live.as_mut().unwrap();
        live.status = SessionStatus::Idle;
        live.background = Some(dot_agent_deck::event::BackgroundWork {
            commands: 2,
            subagents: 1,
            since_ms: Some(1_756_684_800_123),
            awaited: 0,
        });
        live.background_revision = Some(7);
        let mapped = map_agent(record.clone());
        assert_eq!(
            mapped.background,
            Some(DesktopBackground {
                commands: 2,
                subagents: 1,
                since_ms: Some(1_756_684_800_123),
            })
        );
        let value = serde_json::to_value(&mapped).unwrap();
        assert_eq!(
            value["background"],
            serde_json::json!({ "commands": 2, "subagents": 1, "sinceMs": 1_756_684_800_123i64 })
        );

        // No start instant: the key is omitted, the counts stay.
        record.live.as_mut().unwrap().background = Some(dot_agent_deck::event::BackgroundWork {
            commands: 0,
            subagents: 3,
            since_ms: None,
            awaited: 0,
        });
        let value = serde_json::to_value(map_agent(record.clone())).unwrap();
        assert_eq!(
            value["background"],
            serde_json::json!({ "commands": 0, "subagents": 3 })
        );

        // The daemon's explicit clear shows nothing.
        record.live.as_mut().unwrap().background =
            Some(dot_agent_deck::event::BackgroundWork::default());
        let value = serde_json::to_value(map_agent(record.clone())).unwrap();
        assert!(value.get("background").is_none());

        // Nor does a record with no live snapshot, or an older daemon's.
        record.live.as_mut().unwrap().background = None;
        assert!(map_agent(record.clone()).background.is_none());
        record.live = None;
        assert!(map_agent(record).background.is_none());
    }

    /// PRD #745 M8: the two `SessionSnapshot` fields the desktop's own DTO used
    /// to drop even though the daemon sends them and the desktop parses them.
    #[test]
    fn agent_mapping_surfaces_the_last_prompt_and_the_write_lease() {
        let mut record = fixture_record();
        let live = record.live.as_mut().unwrap();
        live.last_user_prompt = Some("ship the overview".into());
        live.live_target = Some(LiveTarget {
            kind: TargetKind::Pty,
            writable: Writable::Live,
        });

        let value = serde_json::to_value(map_agent(record)).unwrap();
        assert_eq!(value["lastUserPrompt"], "ship the overview");
        assert_eq!(value["writeLease"], "write");
    }

    /// PRD #745 M9: the daemon's `last_activity_ms` reaches the webview as the
    /// same integer, under `lastActivityMs`, with no reformatting and no clamp.
    ///
    /// Pinned on the SERIALIZED value because a `serde_json` number is where a
    /// silent unit change would show up — seconds instead of milliseconds
    /// divides it by a thousand and every relative time on the overview becomes
    /// fifty-seven years, which is why the field carries its unit in its name.
    #[test]
    fn agent_mapping_surfaces_the_last_activity_instant_unchanged() {
        let mut record = fixture_record();
        record.live.as_mut().unwrap().last_activity_ms = Some(1_756_684_800_123);

        let value = serde_json::to_value(map_agent(record)).unwrap();
        assert_eq!(value["lastActivityMs"], 1_756_684_800_123i64);
    }

    /// The value is NOT clamped or validated here, deliberately: the daemon's
    /// `last_activity` is producer-supplied and can land in the future, and the
    /// only seam that can judge that is the one holding the other clock. A
    /// far-future instant therefore crosses this boundary intact, and the
    /// webview is what refuses to relativise it.
    #[test]
    fn a_future_last_activity_crosses_the_dto_boundary_intact() {
        let far_future = 4_102_444_800_000i64; // 2100-01-01T00:00:00Z
        let mut record = fixture_record();
        record.live.as_mut().unwrap().last_activity_ms = Some(far_future);

        let value = serde_json::to_value(map_agent(record)).unwrap();
        assert_eq!(value["lastActivityMs"], far_future);
    }

    /// PRD #745 M11: the daemon's `spawned_at_ms` reaches the webview as the
    /// same integer, under `spawnedAtMs`, with no reformatting and no clamp —
    /// and it comes off the RECORD, so it survives a record carrying no live
    /// session at all.
    ///
    /// That last half is the whole reason spawn time beats
    /// `SessionState.started_at`: a session exists only once a hook event has
    /// arrived, so an agent that has never emitted one has no start instant —
    /// and it is exactly the agent whose uptime a reader most wants. Pinned on
    /// the SERIALIZED value for the same reason M9's is: a seconds/milliseconds
    /// slip is a ×1000 error, which is why the unit is in the name.
    #[test]
    fn agent_mapping_surfaces_the_spawn_instant_unchanged() {
        let mut record = fixture_record();
        record.spawned_at_ms = Some(1_756_684_800_123);

        let value = serde_json::to_value(map_agent(record.clone())).unwrap();
        assert_eq!(value["spawnedAtMs"], 1_756_684_800_123i64);

        // No live snapshot, same answer: the daemon knows when it forked a
        // process whether or not that process has ever reported anything.
        record.live = None;
        let value = serde_json::to_value(map_agent(record)).unwrap();
        assert_eq!(value["spawnedAtMs"], 1_756_684_800_123i64);
        assert!(value.get("lastActivityMs").is_none());
    }

    /// Issue #1496: the authoring kind the daemon recorded reaches the webview
    /// as `authoringKind`, in the daemon's kebab-case spelling the dashboard's
    /// kind filter matches on, and an agent with none carries no key at all.
    #[test]
    fn agent_mapping_surfaces_the_recorded_authoring_kind() {
        let value = serde_json::to_value(map_agent(fixture_record())).unwrap();
        assert!(value.get("authoringKind").is_none(), "{value}");

        for kind in AuthoringKind::ALL {
            let mut record = fixture_record();
            record.authoring_kind = Some(kind);
            let value = serde_json::to_value(map_agent(record)).unwrap();
            assert_eq!(value["authoringKind"], kind.as_str());
        }
    }

    /// The absent case for both, pinned in the SERIALIZED shape: the keys are
    /// missing from the JSON the webview receives rather than present and null,
    /// so `agent.lastUserPrompt` is `undefined` there and absence survives the
    /// boundary.
    #[test]
    fn absent_prompt_and_lease_are_omitted_from_the_frontend_shape() {
        let value = serde_json::to_value(map_agent(fixture_record())).unwrap();
        assert!(value.get("lastUserPrompt").is_none());
        assert!(value.get("writeLease").is_none());
        // PRD #745 M9, same rule: no key at all, so `agent.lastActivityMs` is
        // `undefined` in the webview and the column renders nothing.
        assert!(value.get("lastActivityMs").is_none());
        // PRD #745 M11, same rule again: a daemon that did not spawn the agent
        // — or one predating the field — sends no key, and the uptime column
        // renders nothing rather than a fabricated age.
        assert!(value.get("spawnedAtMs").is_none());
    }

    /// Only `Writable` decides the lease, and its `#[serde(other)]` catch-all
    /// means an unknown future value arrives as `None` — so the non-writable
    /// answer is what a daemon this build does not understand produces.
    #[test]
    fn write_lease_projects_every_writable_value() {
        let lease = |writable| {
            let mut record = fixture_record();
            record.live.as_mut().unwrap().live_target = Some(LiveTarget {
                kind: TargetKind::Tmux,
                writable,
            });
            map_agent(record).write_lease
        };
        assert_eq!(lease(Writable::Live), Some("write"));
        assert_eq!(lease(Writable::HistoryOnly), Some("read"));
        assert_eq!(lease(Writable::None), Some("none"));
    }

    /// PRD #745 M8: the orchestration tab's own cwd, which the `..` rest
    /// pattern in `map_tab` used to swallow.
    #[test]
    fn orchestration_tab_carries_the_orchestration_cwd() {
        let tab = |orchestration_cwd| {
            serde_json::to_value(map_tab(Some(&TabMembership::Orchestration {
                name: "dot-agent-deck".into(),
                role_index: 1,
                role_name: "coder".into(),
                is_start_role: false,
                orchestration_cwd,
                display_title: Some("PRD #745".into()),
                orchestration_id: Some("orc-745".into()),
            })))
            .unwrap()
        };

        let reported = tab(Some("/home/dev/code/dot-agent-deck".into()));
        assert_eq!(reported["kind"], "orchestration");
        assert_eq!(reported["cwd"], "/home/dev/code/dot-agent-deck");
        assert_eq!(reported["roleName"], "coder");
        assert_eq!(reported["orchestrationId"], "orc-745");

        // Absent stays absent: an orchestration whose cwd the daemon did not
        // report has no key at all, so the group header states nothing rather
        // than a placeholder.
        assert!(tab(None).get("cwd").is_none());
    }

    #[test]
    fn asymmetric_dimensions_keep_rows_then_cols_and_clamp() {
        assert_eq!(validate_dimensions(50, 200).unwrap(), (50, 200));
        assert!(validate_dimensions(0, 200).is_err());
        assert_eq!(
            validate_dimensions(u16::MAX, u16::MAX).unwrap(),
            (PTY_RESIZE_DIM_MAX, PTY_RESIZE_DIM_MAX)
        );
    }

    #[test]
    fn terminal_input_is_bounded() {
        assert!(validate_terminal_input(&vec![0; TERMINAL_INPUT_MAX_BYTES]).is_ok());
        assert!(validate_terminal_input(&vec![0; TERMINAL_INPUT_MAX_BYTES + 1]).is_err());
    }

    #[test]
    fn command_validation_rejects_blank_nul_and_oversize_values() {
        assert!(validate_command(None).is_ok());
        assert!(validate_command(Some("codex --model gpt-5.6-sol")).is_ok());
        assert!(validate_command(Some("  ")).is_err());
        assert!(validate_command(Some("codex\0oops")).is_err());
        let oversized = "x".repeat(COMMAND_MAX_BYTES + 1);
        assert!(validate_command(Some(&oversized)).is_err());
    }

    #[test]
    fn profile_start_action_uses_camel_case_fields() {
        let action: DesktopAction = serde_json::from_value(serde_json::json!({
            "type": "start_agent",
            "deckId": "deck-000000000000dec1",
            "command": "codex --model gpt-5.6-sol",
            "cwd": "/tmp/project",
            "displayName": "builder",
            "rows": 30,
            "cols": 110
        }))
        .unwrap();
        assert!(matches!(
            action,
            DesktopAction::StartAgent {
                deck_id,
                display_name: Some(name),
                rows: Some(30),
                cols: Some(110),
                ..
            } if name == "builder" && deck_id == "deck-000000000000dec1"
        ));
    }

    /// Scenario: the webview sends a `start_agent` that names no deck. It must
    /// fail to decode — PRD #1223 M3 made `deckId` required so that a start can
    /// never fall back to the applied selection, which under All Decks is the
    /// local deck whatever the user was looking at (#1083).
    #[test]
    fn a_start_agent_action_without_a_deck_is_refused_at_decode() {
        let refused = serde_json::from_value::<DesktopAction>(serde_json::json!({
            "type": "start_agent",
            "command": "codex"
        }));
        let error = match refused {
            Ok(_) => panic!("a start with no deck must not decode"),
            Err(error) => error.to_string(),
        };
        assert!(
            error.contains("deckId"),
            "the refusal names the field: {error}"
        );
    }

    /// Scenario: the webview sends `start_agent` with an `authoringKind` (PRD
    /// #1223 M7). Each of the three kinds decodes to the crate's own enum, an
    /// absent one decodes as a plain start, and a kind this build does not know
    /// fails the decode rather than reaching a deck as a plain start with no
    /// seed.
    #[test]
    fn a_start_agent_action_carries_a_closed_authoring_kind() {
        let decode = |kind: Option<&str>| {
            let mut action = serde_json::json!({
                "type": "start_agent",
                "deckId": "deck-000000000000dec1",
                "command": "claude",
                "cwd": "/srv/repo",
            });
            if let Some(kind) = kind {
                action["authoringKind"] = kind.into();
            }
            serde_json::from_value::<DesktopAction>(action)
        };
        for kind in AuthoringKind::ALL {
            assert!(
                matches!(
                    decode(Some(kind.as_str())),
                    Ok(DesktopAction::StartAgent { authoring_kind: Some(decoded), .. }) if decoded == kind
                ),
                "{} decodes",
                kind.as_str()
            );
        }
        assert!(matches!(
            decode(None),
            Ok(DesktopAction::StartAgent {
                authoring_kind: None,
                ..
            })
        ));
        assert!(
            decode(Some("orchestration")).is_err(),
            "an unknown kind is refused at decode"
        );
    }

    /// Scenario: the webview sends `start_orchestration` (PRD #1223 M6). The
    /// deck, path and orchestration are required — a launch with no deck is
    /// refused at decode rather than defaulted to the selection — and the run
    /// title and config revision are optional and carried verbatim.
    #[test]
    fn a_start_orchestration_action_names_its_deck_and_carries_its_title() {
        let decoded = serde_json::from_value::<DesktopAction>(serde_json::json!({
            "type": "start_orchestration",
            "deckId": "deck-000000000000dec1",
            "path": "/srv/repo",
            "orchestration": "loop",
            "displayTitle": "repo-orchestrator-2",
            "configRevision": "fnv1a128-00",
        }));
        assert!(matches!(
            decoded,
            Ok(DesktopAction::StartOrchestration {
                ref deck_id,
                ref path,
                ref orchestration,
                display_title: Some(ref title),
                config_revision: Some(ref revision),
                rows: None,
                cols: None,
            }) if deck_id == "deck-000000000000dec1"
                && path == "/srv/repo"
                && orchestration == "loop"
                && title == "repo-orchestrator-2"
                && revision == "fnv1a128-00"
        ));
        assert!(matches!(
            serde_json::from_value::<DesktopAction>(serde_json::json!({
                "type": "start_orchestration",
                "deckId": "deck-000000000000dec1",
                "path": "/srv/repo",
                "orchestration": "loop",
            })),
            Ok(DesktopAction::StartOrchestration {
                display_title: None,
                config_revision: None,
                ..
            })
        ));
        assert!(
            serde_json::from_value::<DesktopAction>(serde_json::json!({
                "type": "start_orchestration",
                "path": "/srv/repo",
                "orchestration": "loop",
            }))
            .is_err(),
            "a launch with no deck is refused at decode"
        );
    }

    /// PRD #1487 M5: Replace daemon is `desktop_upgrade_daemon` on the local
    /// deck now, so the action it used to be is gone — refused at decode
    /// rather than quietly running the old stop-and-respawn path.
    #[test]
    fn restart_daemon_is_no_longer_an_action() {
        assert!(
            serde_json::from_value::<DesktopAction>(serde_json::json!({
                "type": "restart_daemon"
            }))
            .is_err()
        );
    }

    #[test]
    fn allow_build_mismatch_action_needs_no_payload() {
        let action: DesktopAction = serde_json::from_value(serde_json::json!({
            "type": "allow_build_mismatch"
        }))
        .unwrap();
        assert!(matches!(
            action,
            DesktopAction::AllowBuildMismatch { deck_id: None }
        ));
    }

    /// Issue #1472: the overview names the deck the button was pressed on.
    #[test]
    fn allow_build_mismatch_action_carries_the_deck_it_was_pressed_on() {
        let action: DesktopAction = serde_json::from_value(serde_json::json!({
            "type": "allow_build_mismatch",
            "deckId": "remote:prod"
        }))
        .unwrap();
        assert!(matches!(
            action,
            DesktopAction::AllowBuildMismatch { deck_id: Some(ref deck) } if deck == "remote:prod"
        ));
    }

    #[test]
    fn disconnected_snapshot_is_fixture_safe_and_sanitized() {
        let snapshot =
            disconnected_snapshot(&crate::local_deck::local_endpoint(), "offline\u{1b}[31m");
        assert_eq!(snapshot.connection.status, ConnectionStatus::Disconnected);
        assert_eq!(snapshot.connection.error.as_deref(), Some("offline[31m"));
        assert!(snapshot.agents.is_empty());
        let value = serde_json::to_value(snapshot).unwrap();
        assert_eq!(value["connection"]["status"], "disconnected");
        assert_eq!(value["source"], "daemon");
        // No daemon answered, so there is no stamp-only mismatch to override —
        // and the field is PRESENT rather than absent, because the webview
        // branches on it (issue #801).
        assert_eq!(value["connection"]["buildStampMismatchOnly"], false);
    }

    #[test]
    fn desktop_pane_ids_are_unique_and_pass_daemon_validation() {
        let first = mint_desktop_pane_id();
        let second = mint_desktop_pane_id();
        assert_ne!(first, second);
        assert!(is_valid_pane_id_env(&first));
        assert!(is_valid_pane_id_env(&second));
    }

    // -----------------------------------------------------------------------
    // PRD #819 audit fix (P2, finding 1): daemon identities cross this seam
    // unmodified, and the escaping lives in a sibling field.
    // -----------------------------------------------------------------------

    /// A path this seam is not allowed to rewrite, and a name it is.
    ///
    /// `\u{1}` is an ASCII control character `safe_message` strips. A canonical
    /// path can carry one — `canonicalize_project_dir` checks UTF-8 and
    /// directory-ness, not control-freeness — and `is_valid_cwd` refuses one,
    /// so this is the shape where scrubbing turned a path the daemon would
    /// refuse into a *different* path it accepts.
    const CONTROL: &str = "\u{1}";

    fn control_bearing_path() -> String {
        format!("/srv/pro{CONTROL}jects/api")
    }

    /// Scenario: the daemon resolves a project whose canonical path carries a
    /// control character and whose config revision is echoed back on the
    /// launch. Both are identities; the basename shown beside them is not.
    #[test]
    fn a_resolved_project_carries_its_path_and_revision_verbatim() {
        let path = control_bearing_path();
        let revision = format!("fnv{CONTROL}1a-deadbeef");
        let mapped = map_resolved_project(ResolvedProject {
            path: path.clone(),
            orchestrations: Vec::new(),
            config_revision: Some(revision.clone()),
        });

        assert_eq!(mapped.path, path);
        assert_eq!(
            mapped.config_revision.as_deref(),
            Some(revision.as_str()),
            "a re-spelled revision fails the daemon's comparison for an invisible reason"
        );
        assert_eq!(mapped.display_path, "/srv/projects/api");
        assert_eq!(
            mapped.display_name, "api",
            "the basename is split off the VERBATIM path and scrubbed afterwards"
        );
    }

    /// Scenario: the daemon resolves a project on **Windows**, where a canonical
    /// path is `\\?\C:\Users\dev\project` and contains no `/` at all. The picker
    /// must label it `project`, not with the whole path.
    ///
    /// PRD #819 Greptile P2(e). The basename used to be `path.rsplit('/')`, and
    /// project resolution is NOT refused on Windows — only `PrepareOrchestration` is,
    /// with `unsupported-platform`, because only its publish carries an
    /// owner-only guarantee it cannot deliver there. So a Windows client lists
    /// and resolves, every segment fell out of the `/` split, and the whole path
    /// was shown where a directory name belongs. `Path::file_name` is the
    /// platform's own answer, verbatim prefix included.
    ///
    /// `#[cfg(windows)]` because the claim is about the Windows target's path
    /// parser: asserting it from a Unix run would report a wider result than was
    /// measured. Its sibling below pins the Unix half of the same change.
    #[cfg(windows)]
    #[test]
    fn a_windows_canonical_path_is_labelled_with_its_directory_name() {
        for (path, expected) in [
            (r"\\?\C:\Users\dev\project", "project"),
            (r"C:\Users\dev\project", "project"),
            (r"C:\Users\dev\project\", "project"),
            // A mixed separator is still a separator to the Windows parser.
            (r"C:\Users\dev/project", "project"),
        ] {
            let mapped = map_resolved_project(ResolvedProject {
                path: path.to_string(),
                orchestrations: Vec::new(),
                config_revision: None,
            });
            assert_eq!(
                mapped.display_name, expected,
                "{path:?} names the directory {expected:?}"
            );
            assert_eq!(mapped.path, path, "the identity must be carried verbatim");
        }
    }

    /// Scenario: the daemon resolves a Unix project whose directory name
    /// contains a backslash — a perfectly ordinary Unix filename, since only `/`
    /// and NUL are excluded. The label must be that name, backslash included.
    ///
    /// This is the guard on P2(e)'s fix rather than the regression test for it:
    /// the tempting way to "support Windows" is to split on `/` and `\` on every
    /// platform, which would cut this name in half and label the project
    /// `ird`. `Path::file_name` is per-target, so it treats the backslash as a
    /// separator only where the platform does.
    #[cfg(unix)]
    #[test]
    fn a_unix_directory_name_containing_a_backslash_survives_whole() {
        let mapped = map_resolved_project(ResolvedProject {
            path: r"/srv/projects/we\ird".to_string(),
            orchestrations: Vec::new(),
            config_revision: None,
        });
        assert_eq!(mapped.display_name, r"we\ird");
        assert_eq!(mapped.path, r"/srv/projects/we\ird");
    }

    /// Scenario: the shapes the basename derivation has to survive on any
    /// platform — a trailing separator, and a root that names no directory at
    /// all. The root falls back to the whole path, which is what it did before
    /// and is the only honest label available for it.
    #[test]
    fn a_trailing_separator_and_a_rootless_path_still_produce_a_label() {
        for (path, expected) in [("/srv/projects/api/", "api"), ("/", "/")] {
            let mapped = map_resolved_project(ResolvedProject {
                path: path.to_string(),
                orchestrations: Vec::new(),
                config_revision: None,
            });
            assert_eq!(mapped.display_name, expected, "{path:?}");
            assert_eq!(mapped.path, path, "the identity must be carried verbatim");
        }
    }

    /// Scenario: a canonical path longer than `safe_message`'s 2048-character
    /// truncation but inside the wire bound the daemon documents
    /// (`agent_pty::CWD_MAX_LEN`, 4096 bytes). It used to be submitted
    /// truncated, i.e. as a different directory; it must now survive whole.
    #[test]
    fn an_oversized_canonical_path_is_carried_whole_rather_than_truncated() {
        let path = format!("/{}", "p".repeat(3000));
        assert!(
            is_valid_cwd(&path),
            "the fixture must be inside the daemon's own wire bound, or it proves nothing"
        );
        let mapped = map_resolved_project(ResolvedProject {
            path: path.clone(),
            orchestrations: Vec::new(),
            config_revision: None,
        });

        assert_eq!(mapped.path.len(), path.len());
        assert_eq!(mapped.path, path);
        assert_eq!(
            mapped.display_path.chars().count(),
            ERROR_MESSAGE_MAX_CHARS,
            "the display twin is still bounded"
        );
    }

    /// Scenario: an orchestration and one of its roles carry control
    /// characters. Both names are protocol identities — the orchestration's
    /// goes back as `PrepareOrchestration.orchestration`, the role's is matched by
    /// `order_orchestration_roles` and becomes the pane's `display_name` — so both
    /// cross verbatim, with escaped twins for the picker.
    #[test]
    fn orchestration_and_role_names_reach_the_daemon_unmodified() {
        let orchestration_name = format!("lo{CONTROL}op");
        let role_name = format!("plan{CONTROL}ner");
        let mapped = map_resolved_project(ResolvedProject {
            path: "/srv/projects/api".into(),
            orchestrations: vec![ProjectOrchestration {
                name: orchestration_name.clone(),
                default: true,
                roles: vec![dot_agent_deck::event::ProjectRole {
                    name: role_name.clone(),
                    start: true,
                    runs_in: Default::default(),
                }],
            }],
            config_revision: None,
        });

        let orchestration = &mapped.orchestrations[0];
        assert_eq!(orchestration.name, orchestration_name);
        assert_eq!(orchestration.display_name, "loop");
        assert_eq!(orchestration.roles[0].name, role_name);
        assert_eq!(orchestration.roles[0].display_name, "planner");
        assert!(orchestration.roles[0].start);
    }

    /// Scenario (PRD #1223 audit F6): `desktop_run_action`'s rejection is the
    /// bare string every webview `catch` already reads — including a launch
    /// whose cleanup was confirmed — and only a launch that could not confirm
    /// every stop rejects with an object carrying the roles as data.
    #[test]
    fn a_launch_rejection_carries_unconfirmed_stops_as_data_and_every_other_is_a_string() {
        assert_eq!(
            serde_json::to_value(DesktopActionError::from("deck refused")).unwrap(),
            serde_json::json!("deck refused")
        );
        assert_eq!(
            serde_json::to_value(DesktopActionError::launch(
                "failed; stopped 2 already-started role(s)".into(),
                Vec::new()
            ))
            .unwrap(),
            serde_json::json!("failed; stopped 2 already-started role(s)"),
            "a confirmed rollback needs no warning, so it keeps the string shape"
        );
        assert_eq!(
            serde_json::to_value(DesktopActionError::launch(
                "failed; cleanup could not confirm stop".into(),
                vec!["reviewer".into(), "plan\u{1b}ner".into()]
            ))
            .unwrap(),
            serde_json::json!({
                "message": "failed; cleanup could not confirm stop",
                "unconfirmedStops": ["reviewer", "planner"],
            }),
            "each role name goes through safe_message"
        );
    }

    /// Scenario (PRD #1790 review R10): a refused Stop daemon rejects with
    /// the refusal as data — the daemon's summary and one line per agent —
    /// beside every line on one string, which ends with the CLI's way to stop
    /// anyway, as the TUI shows it.
    #[test]
    fn a_stop_refusal_rejects_with_its_lines_as_data() {
        let view = dot_agent_deck::daemon_stop::StopRefusalView {
            summary: "daemon has 1 managed agent(s) running; pass --force to terminate them".into(),
            agents: vec!["coder — will not come back".into()],
        };
        assert_eq!(
            serde_json::to_value(DesktopActionError::StopRefused((&view).into())).unwrap(),
            serde_json::json!({
                "message": format!(
                    "{}\ncoder — will not come back\n{}",
                    view.summary,
                    dot_agent_deck::daemon_stop::STOP_ANYWAY_HINT
                ),
                "summary": view.summary,
                "stopHeldBy": ["coder — will not come back"],
            })
        );
    }

    /// Issue #1350's review: `desktop_set_settings` rejects with a plain
    /// string, as it always did, except for a save whose deck edits landed and
    /// whose `desktop.toml` write did not — that one carries the settings as
    /// they are on disk, for the webview to show.
    #[test]
    fn a_settings_rejection_is_a_string_unless_the_save_was_partial() {
        assert_eq!(
            serde_json::to_value(DesktopSettingsSaveError::from("disk full".to_string())).unwrap(),
            serde_json::json!("disk full")
        );
        let written = crate::settings::DesktopSettings::default();
        let mut expected = serde_json::to_value(&written).unwrap();
        // Issue #2663: the re-read carries its revision beside the document's
        // own keys.
        expected["revision"] = serde_json::json!(7);
        assert_eq!(
            serde_json::to_value(DesktopSettingsSaveError::Partial(Box::new(
                DesktopPartialSettingsSave {
                    message: "the deck list was saved".into(),
                    written: RevisedSettings {
                        settings: written.clone(),
                        revision: 7,
                    },
                }
            )))
            .unwrap(),
            serde_json::json!({
                "message": "the deck list was saved",
                "written": expected,
            })
        );
    }

    /// Scenario: the longest name the daemon will project is one this crate's
    /// own launch validation accepts. This is the consumer half of the limit
    /// reconciliation — the daemon's `MAX_PROJECTED_LAUNCH_NAME_BYTES` is now
    /// `agent_pty::DISPLAY_NAME_MAX_LEN`, so the offered set is the launchable
    /// set and the launch's name check (`is_valid_display_name`, which both
    /// orchestration launches run) cannot refuse a name the picker offered on
    /// length alone.
    #[test]
    fn the_longest_projected_name_passes_desktop_launch_validation() {
        use dot_agent_deck::project_resolve::MAX_PROJECTED_LAUNCH_NAME_BYTES;

        let at_ceiling = "n".repeat(MAX_PROJECTED_LAUNCH_NAME_BYTES);
        assert!(
            dot_agent_deck::agent_pty::is_valid_display_name(&at_ceiling),
            "an orchestration name at the daemon's projection ceiling must be launchable"
        );
    }

    /// A document naming `hosts` and observing all of them.
    fn observing_all(hosts: &[&str]) -> crate::settings::DesktopSettings {
        use crate::settings::{
            DesktopSettings, EndpointId, EndpointSettings, RemoteEndpointSettings, Selection,
        };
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

    /// **PRD #742 M8's F2.** Scenario: the applied selection is rewritten over
    /// and over between a one-deck document and a three-deck fleet, while three
    /// readers ask [`observed_fleet`] for the answer. Every answer must be one
    /// document's fleet or the other's — never a head from one save with a list
    /// from the next.
    ///
    /// The selection used to be two `RwLock`s written in sequence, and the
    /// comment on the second said they "can never describe different saves"
    /// because there is one writer. That is true of saves and false of reads:
    /// a reader scheduled between the two `write()` calls saw one new value and
    /// one old one. The direction that costs something is
    /// `endpoint_test::release_if_not_observed` reading a pre-save observed set
    /// while a just-added deck's watcher already holds a lease — the probe drops
    /// the map's handle, the watcher's lease keeps the child alive, and the next
    /// `establish()` opens a **second** `ssh` child.
    ///
    /// **What this proves:** that the two halves are one value under one lock,
    /// and that [`observed_fleet`] takes one read of it — a torn pair here would
    /// be `build-box` at the head of a three-deck list, or the local deck at the
    /// head of a one-deck list, and both are rejected below.
    ///
    /// **And it reproduces, which neither of the two people who found it
    /// believed it would.** Both rated the window unreachable-in-practice — two
    /// adjacent lock acquisitions with no `await` between them — and it was
    /// reported only because F1's remedy keys on the value. Run against a
    /// faithful reconstruction of the pre-M8 shape (two statics, two writes,
    /// `observed_fleet` taking two reads) this test failed **6 times out of 6**,
    /// each time on exactly the torn pair the finding describes: the one-deck
    /// document's selected deck at the head of the three-deck document's
    /// observed list, a four-element fleet naming a save that never existed. A
    /// user-driven save is far rarer than this writer loop, so the measurement
    /// bounds nothing about production frequency — what it settles is that the
    /// window is real rather than theoretical, and that this test would have
    /// caught it.
    ///
    /// **What it does NOT prove:** anything about
    /// `release_if_not_observed`, the reader whose torn view actually costs an
    /// `ssh` child. That one needs a live watcher holding a lease, which is an
    /// integration-level setup; this asserts the property they share.
    #[test]
    fn no_reader_assembles_a_fleet_from_two_different_saves() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let _guard = SELECTION_LOCK.blocking_lock();

        let one = selecting_a_remote_deck();
        let all = observing_all(&["build-box.example.com", "laptop.example.com"]);
        // The two reference shapes, each read while nothing else is writing.
        // The local endpoint's wire id may change during the loop if an old
        // daemon's fallback socket appears or disappears on this host.
        apply_settings_selection(&one);
        let fleet_of_one = observed_fleet();
        apply_settings_selection(&all);
        let fleet_of_all = observed_fleet();
        assert_ne!(
            fleet_of_one, fleet_of_all,
            "the two documents must disagree, or this test asserts nothing"
        );
        assert_eq!(fleet_of_one.len(), 1);
        assert_eq!(fleet_of_all.len(), 3);

        static WRITING: AtomicBool = AtomicBool::new(true);
        WRITING.store(true, Ordering::SeqCst);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for turn in 0..20_000 {
                    apply_settings_selection(if turn % 2 == 0 { &one } else { &all });
                }
                WRITING.store(false, Ordering::SeqCst);
            });
            for _ in 0..3 {
                scope.spawn(|| {
                    while WRITING.load(Ordering::SeqCst) {
                        let fleet = observed_fleet();
                        assert!(
                            fleet == fleet_of_one
                                || (fleet.len() == fleet_of_all.len()
                                    && fleet[1..] == fleet_of_all[1..]),
                            "a fleet must describe ONE applied document: {fleet:?} is neither \
                             {fleet_of_one:?} nor the three-deck fleet with remote tail {:?}",
                            &fleet_of_all[1..]
                        );
                    }
                });
            }
        });

        apply_settings_selection(&crate::settings::DesktopSettings::default());
    }

    // -----------------------------------------------------------------------
    // Issue #1198 — the app-level experimental surfaces
    // -----------------------------------------------------------------------

    // The tests that write the process-global `Features` share one lock and
    // one restoring guard, `crate::features_lock`: under a plain `cargo test`
    // they run in one process, and this module is not the only one that
    // writes the flag (`lib.rs`'s card-request test does too).

    /// Every gated surface follows the one flag through its own wrapper: all
    /// hidden while it is off — the shipped default — and all shown once it is
    /// on, with no surface left behind in either direction.
    #[test]
    fn desktop_features_follow_the_experimental_flag() {
        use dot_agent_deck::features::{self, Features};
        let _lock = crate::features_lock::lock_features();
        let _restore = crate::features_lock::RestoreFeatures::current();

        features::set_for_test(Features::test_with(false));
        assert_eq!(
            DesktopFeatures::current(),
            DesktopFeatures {
                show_fleet_view: false,
            }
        );

        features::set_for_test(Features::test_with(true));
        assert_eq!(
            DesktopFeatures::current(),
            DesktopFeatures {
                show_fleet_view: true,
            }
        );
    }

    /// The wire shape the webview's `DesktopFeaturesDto` reads: camelCase keys,
    /// one per gated surface, and nothing else.
    #[test]
    fn desktop_features_serialise_in_camel_case() {
        let value = serde_json::to_value(DesktopFeatures {
            show_fleet_view: true,
        })
        .expect("serialises");
        assert_eq!(
            value,
            serde_json::json!({
                "showFleetView": true,
            })
        );
    }

    /// PR #1623 review: a failed start rejects with its failure kind and its
    /// technical detail beside the sentence, every string scrubbed; any other
    /// rejection stays the bare string every `catch` already reads.
    #[test]
    fn a_failed_start_rejects_with_its_detail() {
        use dot_agent_deck::daemon_start::{StartFailure, StartProblem};
        let failed = DesktopStartDaemonError::Failed(DesktopStartFailure::new(&StartProblem {
            failure: StartFailure::StartFailed,
            message: "Could not start the daemon on this machine.".into(),
            detail: Some("spawn: \u{7}No such file or directory".into()),
        }));
        assert_eq!(
            serde_json::to_value(&failed).unwrap(),
            serde_json::json!({
                "message": "Could not start the daemon on this machine.",
                "failure": "start-failed",
                "detail": "spawn: No such file or directory",
            })
        );
        let plain = DesktopStartDaemonError::from("not observed".to_string());
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            serde_json::json!("not observed")
        );
    }

    /// Issue #1637 audit A3: a notice whose command carries a newline (a
    /// hidden second command) or a bidi override reaches the webview with no
    /// command at all, so there is nothing to copy; a newline in the remedy's
    /// words is removed from what is shown. A clean command passes verbatim.
    #[test]
    fn a_hook_notice_command_that_display_would_alter_is_dropped() {
        use dot_agent_deck::daemon_protocol::{HookBinaryNotice, HookBinaryReason};
        let notice = |remedy: &str, command: Option<&str>| HookBinaryNotice {
            binary: "/opt/old/dot-agent-deck".into(),
            agents: vec!["Codex".into()],
            version: Some("0.45.0".into()),
            daemon_version: "0.46.0".into(),
            reason: HookBinaryReason::Older,
            remedy: remedy.into(),
            command: command.map(str::to_string),
        };
        for hostile in [
            "brew upgrade dot-agent-deck\ntouch /tmp/hook-notice-marker",
            "brew upgrade dot-agent-deck\r",
            "brew upgrade \u{202E}kced-tnega-tod",
            "brew upgrade dot-agent-deck\u{2028}touch x",
        ] {
            let dto = HookBinaryNoticeDto::new(&notice("Run:", Some(hostile)));
            assert_eq!(dto.command, None, "{hostile:?}");
            // Never a bare `Run:`: the dropped command's lead-in becomes the
            // daemon's no-command advice.
            assert_eq!(
                dto.remedy,
                dot_agent_deck::daemon_protocol::REMEDY_UPGRADE_OR_REINSTALL,
                "{hostile:?}"
            );
        }
        let over_cap = format!(
            "/{} hooks install",
            "a".repeat(dot_agent_deck::daemon_protocol::MAX_NOTICE_COMMAND_BYTES)
        );
        let dto = HookBinaryNoticeDto::new(&notice("Run:", Some(&over_cap)));
        assert_eq!(dto.command, None);
        assert_eq!(
            dto.remedy,
            dot_agent_deck::daemon_protocol::REMEDY_UPGRADE_OR_REINSTALL
        );
        let dto = HookBinaryNoticeDto::new(&notice("Run:\ntouch /tmp/x", None));
        assert!(!dto.remedy.contains('\n'), "{:?}", dto.remedy);
        let dto = HookBinaryNoticeDto::new(&notice("Run:", Some("brew upgrade dot-agent-deck")));
        assert_eq!(dto.command.as_deref(), Some("brew upgrade dot-agent-deck"));
    }
}

/// PRD #1790 stage 2: one answer of a deck's interrupted work verbs
/// (`interrupted_work_list`, `…_show`, `…_reclaim`, `…_dismiss`), as the
/// webview reads it. `answered` carries the daemon's answer as the daemon
/// sent it (`dot_agent_deck::interrupted_work`'s own shape, which the
/// webview mirrors) and the daemon process it came from; `unsupported`
/// means the deck's daemon does not advertise `interrupted-work`, or is no
/// longer the process the webview named, and nothing was sent — the webview
/// shows nothing for it, never an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum InterruptedWorkReply<T> {
    Answered {
        /// The daemon process that answered: the one the request named.
        instance: String,
        answer: T,
    },
    Unsupported,
}

#[cfg(test)]
mod fleet_view_dto_tests {
    /// Scenario: a daemon answers a Fleet control press with an inbox message id. A well-formed id reaches the webview as sent; a 2 MiB id, an id with a character outside the message-id rule and one a byte past its bound reach it as an empty id.
    #[test]
    fn a_control_reply_id_is_admitted_by_the_message_id_rule() {
        use dot_agent_deck::fleet_view_store::MAX_REQUEST_ID_BYTES;
        assert_eq!(
            super::fleet_reply_message_id("m-oj4hazfz-6aa0e915bd381715".to_string()),
            "m-oj4hazfz-6aa0e915bd381715"
        );
        let longest = "m".repeat(MAX_REQUEST_ID_BYTES);
        assert_eq!(super::fleet_reply_message_id(longest.clone()), longest);
        assert_eq!(
            super::fleet_reply_message_id("m".repeat(MAX_REQUEST_ID_BYTES + 1)),
            ""
        );
        assert_eq!(
            super::fleet_reply_message_id("m".repeat(2 * 1024 * 1024)),
            ""
        );
        assert_eq!(super::fleet_reply_message_id("m 1<b>".to_string()), "");
        assert_eq!(super::fleet_reply_message_id(String::new()), "");
    }

    use super::*;
    use dot_agent_deck::fleet_view_store::FleetCheckedRef;
    use serde_json::json;

    /// PRD #2557: each deck-checked fact reaches the webview in the shape
    /// the Fleet view reads: a pull request with its verdict, labels and
    /// `checkedAt`, `main`'s CI, and an agent's live status.
    #[test]
    fn fleet_checked_refs_reach_the_webview_in_the_fleet_views_shape() {
        let reference: FleetCheckedRef = serde_json::from_value(json!({
            "type": "reference",
            "field": "pr",
            "kind": "pull_request",
            "claim": "#7",
            "repo": "o/r",
            "number": 7,
            "url": "https://github.com/o/r/pull/7",
            "result": {
                "status": "checked",
                "state": "open",
                "review": "approved",
                "checked_at": "2026-11-28T13:17:00Z",
                "stale": false,
                "verdict": "needs_person",
                "merge_state": "dirty",
                "pull_request_labels": [{"name": "needs-human-eye", "color": "d73a4a"}]
            }
        }))
        .expect("a daemon reference");
        let fact = fleet_checked_ref(reference);
        assert_eq!(fact["kind"], "pull_request");
        assert_eq!(fact["number"], 7);
        assert_eq!(fact["result"]["status"], "checked");
        assert_eq!(fact["result"]["verdict"], "needs_person");
        assert_eq!(fact["result"]["checkedAt"], "2026-11-28T13:17:00Z");
        assert_eq!(fact["result"]["labels"][0]["name"], "needs-human-eye");

        let main_ci: FleetCheckedRef = serde_json::from_value(json!({
            "type": "main_ci",
            "repo": "o/r",
            "result": {
                "status": "checked",
                "branch": "main",
                "commit": "abc",
                "state": "failing",
                "url": "https://github.com/o/r/commit/abc",
                "checked_at": "2026-11-28T13:17:00Z"
            }
        }))
        .expect("a daemon main CI fact");
        let fact = fleet_checked_ref(main_ci);
        assert_eq!(fact["kind"], "main_ci");
        assert_eq!(fact["result"]["state"], "failing");
        assert_eq!(fact["result"]["branch"], "main");

        let agent = fleet_checked_ref(FleetCheckedRef::Agent {
            agent: "coder".into(),
            pane_id: Some("p2".into()),
            agent_id: Some("a2".into()),
            status: "working".into(),
        });
        assert_eq!(
            agent,
            json!({"kind": "agent", "agent": "coder", "paneId": "p2", "agentId": "a2", "status": "working"})
        );
    }

    /// PRD #2557: a listing serialises in camelCase with each view's
    /// messages exactly as the dispatcher sent them.
    #[test]
    fn a_fleet_views_listing_serialises_for_the_webview() {
        let list: dot_agent_deck::fleet_view_store::FleetViewList = serde_json::from_value(json!({
            "dispatchers": [{
                "dispatcher_pane_id": "p1",
                "agent_id": "a1",
                "name": "dispatcher",
                "status": "idle",
                "view": {"revision": 3, "view_id": "a1-3-00ff", "composed_at": "2026-11-28T13:17:00Z", "messages": example_view()},
                "asked_at": "2026-11-28T13:19:00Z",
                "not_answering": true,
                "deliveries": [{
                    "request_id": "r1", "source_component_id": "go", "text": "Hold #1",
                    "sent_at": "2026-11-28T13:20:00Z", "state": "queued", "message_id": "m1", "revision": 3
                }]
            }],
            "unowned_agents": ["p9"]
        }))
        .expect("a daemon listing");
        let dto = FleetViewsDto::admit("deck".into(), list);
        let wire = serde_json::to_value(&dto).unwrap();
        let row = &wire["dispatchers"][0];
        assert_eq!(row["dispatcherPaneId"], "p1");
        assert_eq!(row["view"]["revision"], 3);
        assert_eq!(row["view"]["viewId"], "a1-3-00ff");
        assert_eq!(row["view"]["composedAt"], "2026-11-28T13:17:00Z");
        assert_eq!(row["view"]["messages"], example_view());
        assert_eq!(row["refused"], serde_json::Value::Null);
        assert_eq!(row["askedAt"], "2026-11-28T13:19:00Z");
        assert_eq!(row["notAnswering"], true);
        assert_eq!(row["deliveries"][0]["sourceComponentId"], "go");
        assert_eq!(row["deliveries"][0]["sentAt"], "2026-11-28T13:20:00Z");
        assert_eq!(wire["unownedAgents"], json!(["p9"]));
        assert!(
            wire.get("typedPresses").is_none(),
            "a deck not known to advertise typed-presses names nothing"
        );
        let typed = FleetViewsDto {
            typed_presses: true,
            ..dto
        };
        assert_eq!(
            serde_json::to_value(&typed).unwrap()["typedPresses"],
            true,
            "issue #2620: the webview refuses a leading /, ! or # only for such a deck"
        );
    }

    /// A view with `components` and the data-model values `data`, as a
    /// dispatcher composing against a newer catalog than this app's could
    /// send it.
    fn view_of(
        components: serde_json::Value,
        data: &[(&str, serde_json::Value)],
    ) -> serde_json::Value {
        let mut messages = vec![
            json!({"version": "1.0", "createSurface": {"surfaceId": "fleet", "catalogId": dot_agent_deck::fleet_view::CATALOG_ID}}),
            json!({"version": "1.0", "updateComponents": {"surfaceId": "fleet", "components": components}}),
        ];
        for (path, value) in data {
            messages.push(json!({"version": "1.0", "updateDataModel": {"surfaceId": "fleet", "path": path, "value": value}}));
        }
        messages.push(json!({"version": "1.0", "updateDataModel": {"surfaceId": "fleet", "path": "/composedAt", "value": "2026-11-30T10:00:00Z"}}));
        serde_json::Value::Array(messages)
    }

    /// The admitted row for a dispatcher whose stored view is `messages`.
    fn admitted_row(messages: serde_json::Value) -> serde_json::Value {
        let (wire, _) = admitted(listing(
            json!({"revision": 1, "view_id": "a1-1-00ff", "composed_at": "2026-11-30T10:00:00Z", "messages": messages}),
            json!([]),
        ));
        wire["dispatchers"][0].clone()
    }

    /// The components the webview gets for `row`, by id.
    fn shown_components(
        row: &serde_json::Value,
    ) -> std::collections::BTreeMap<String, serde_json::Value> {
        row["view"]["messages"]
            .as_array()
            .expect("an admitted view")
            .iter()
            .filter_map(|m| m["updateComponents"]["components"].as_array())
            .flatten()
            .map(|c| (c["id"].as_str().unwrap().to_string(), c.clone()))
            .collect()
    }

    /// Issue #2616: an app older than the catalog a view was composed at is
    /// given a known component carrying a property its own catalog does not
    /// have. The property is dropped and the view drawn, rather than the
    /// whole view refused.
    #[test]
    fn fleet_tolerance_drops_an_unknown_optional_property() {
        let row = admitted_row(view_of(
            json!([
                {"id": "root", "component": "Column", "children": ["why"], "density": "compact"},
                {"id": "why", "component": "Text", "text": "Approved.", "tone": "ok", "emphasis": "strong", "weight": 2}
            ]),
            &[],
        ));
        assert_eq!(row["refused"], serde_json::Value::Null, "{row}");
        let shown = shown_components(&row);
        assert_eq!(
            shown["why"],
            json!({"id": "why", "component": "Text", "text": "Approved.", "tone": "ok", "weight": 2})
        );
        assert_eq!(
            shown["root"],
            json!({"id": "root", "component": "Column", "children": ["why"]})
        );
    }

    /// Issue #2616: a component type this app's catalog does not know is
    /// drawn as the deck's placeholder, carrying none of the view's own
    /// properties; what only it reached (its children and their data-model
    /// values) is left out, and the rest of the view is drawn unchanged.
    #[test]
    fn fleet_tolerance_draws_an_unknown_component_as_a_placeholder() {
        let row = admitted_row(view_of(
            json!([
                {"id": "root", "component": "Column", "children": ["head", "future", "go"]},
                {"id": "head", "component": "Text", "text": "Two things wait on you."},
                {"id": "future", "component": "FutureWidget", "weight": 1, "title": "<b>hi</b>", "parts": ["inner", "note"], "url": "https://example.invalid"},
                {"id": "inner", "component": "Text", "text": "only the widget reached this"},
                {"id": "note", "component": "TextField", "path": "/note"},
                {"id": "go", "component": "PromptButton", "agent": "dispatcher", "text": "Go"}
            ]),
            &[("/note", json!("draft"))],
        ));
        assert_eq!(row["refused"], serde_json::Value::Null, "{row}");
        let shown = shown_components(&row);
        assert_eq!(
            shown["future"],
            json!({"id": "future", "component": FLEET_PLACEHOLDER_COMPONENT, "weight": 1})
        );
        assert!(
            !shown.contains_key("inner") && !shown.contains_key("note"),
            "{shown:?}"
        );
        assert_eq!(shown["head"]["text"], "Two things wait on you.");
        assert_eq!(shown["go"]["component"], "PromptButton");
        let paths: Vec<&str> = row["view"]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["updateDataModel"]["path"].as_str())
            .collect();
        assert_eq!(
            paths,
            ["/composedAt"],
            "the unbound `/note` value is left out"
        );
    }

    /// Issue #2616: an unknown `root` leaves one placeholder, still a view
    /// this app draws.
    #[test]
    fn fleet_tolerance_turns_an_unknown_root_into_a_lone_placeholder() {
        let row = admitted_row(view_of(
            json!([
                {"id": "root", "component": "Dashboard", "children": ["a"]},
                {"id": "a", "component": "Text", "text": "unreached"}
            ]),
            &[],
        ));
        assert_eq!(row["refused"], serde_json::Value::Null, "{row}");
        let shown = shown_components(&row);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown["root"]["component"], FLEET_PLACEHOLDER_COMPONENT);
    }

    /// Issue #2616: tolerance is not a way past the catalog. A known
    /// component missing a required property is still refused, even beside
    /// an unknown component and an unknown property; so is a known property
    /// of the wrong type.
    #[test]
    fn fleet_tolerance_still_enforces_required_and_typed_properties() {
        let row = admitted_row(view_of(
            json!([
                {"id": "root", "component": "Column", "children": ["bare", "future"]},
                {"id": "bare", "component": "Text", "emphasis": "strong"},
                {"id": "future", "component": "FutureWidget"}
            ]),
            &[],
        ));
        assert_eq!(row["view"], serde_json::Value::Null);
        assert!(
            row["refused"].as_str().unwrap().contains("needs `text`"),
            "{row}"
        );

        let row = admitted_row(view_of(
            json!([
                {"id": "root", "component": "Column", "children": ["n"]},
                {"id": "n", "component": "Stat", "value": 1, "label": 7}
            ]),
            &[],
        ));
        assert_eq!(row["view"], serde_json::Value::Null, "{row}");
    }

    /// Issue #2616: a view that itself names the placeholder type gets the
    /// deck's placeholder, not its own properties.
    #[test]
    fn fleet_tolerance_never_passes_on_a_views_own_placeholder_properties() {
        let row = admitted_row(view_of(
            json!([
                {"id": "root", "component": "Column", "children": ["p"]},
                {"id": "p", "component": FLEET_PLACEHOLDER_COMPONENT, "text": "click https://example.invalid"}
            ]),
            &[],
        ));
        assert_eq!(row["refused"], serde_json::Value::Null, "{row}");
        assert_eq!(
            shown_components(&row)["p"],
            json!({"id": "p", "component": FLEET_PLACEHOLDER_COMPONENT})
        );
    }

    /// The catalog's own example view, which the deck's validator accepts.
    fn example_view() -> serde_json::Value {
        serde_json::from_str(dot_agent_deck::fleet_view::EXAMPLE_VIEW).unwrap()
    }

    /// Issue #2620: a press the deck typed carries its route, typed state,
    /// wait and fail reasons and typed text to the webview in camelCase, a
    /// word a newer daemon names reads `unknown`, and a press made with an
    /// inbox verb carries none of them.
    #[test]
    fn a_typed_press_carries_its_route_and_state_to_the_webview() {
        let list = listing(
            serde_json::Value::Null,
            json!([
                {"request_id": "r1", "source_component_id": "go", "text": "Merge it",
                 "sent_at": "2026-11-28T13:20:00Z", "state": "queued", "message_id": "t-1", "revision": 1,
                 "route": "typed", "typed_state": "waiting", "wait_reason": "agent_busy",
                 "typed_text": "Merge it\nAfter acting on this press, send an updated fleet view with dot-agent-deck fleet send."},
                {"request_id": "r2", "source_component_id": "go", "text": "Hold it",
                 "sent_at": "2026-11-28T13:21:00Z", "state": "not_delivered", "message_id": "t-2", "revision": 1,
                 "route": "typed", "typed_state": "failed", "fail_reason": "a_reason_from_a_newer_deck"},
                {"request_id": "r3", "source_component_id": "go", "text": "Old",
                 "sent_at": "2026-11-28T13:22:00Z", "state": "queued", "message_id": "m-3", "revision": 1},
                {"request_id": "r4", "source_component_id": "go", "text": "To the inbox",
                 "sent_at": "2026-11-28T13:23:00Z", "state": "queued", "message_id": "m-4", "revision": 1,
                 "route": "inbox", "inbox_reason": "integration_outdated"}
            ]),
        );
        let (wire, _) = admitted(list);
        let deliveries = wire["dispatchers"][0]["deliveries"].as_array().unwrap();
        assert_eq!(deliveries[3]["route"], "inbox");
        assert_eq!(deliveries[3]["inboxReason"], "integration_outdated");
        assert!(deliveries[0].get("inboxReason").is_none());
        assert_eq!(deliveries[0]["route"], "typed");
        assert_eq!(deliveries[0]["typedState"], "waiting");
        assert_eq!(deliveries[0]["waitReason"], "agent_busy");
        assert!(
            deliveries[0]["typedText"]
                .as_str()
                .unwrap()
                .starts_with("Merge it\n")
        );
        assert_eq!(deliveries[1]["failReason"], "unknown");
        for field in [
            "route",
            "typedState",
            "waitReason",
            "failReason",
            "typedText",
        ] {
            assert!(deliveries[2].get(field).is_none(), "{field}");
        }
    }

    /// One dispatcher's listing, with `view` and `deliveries` as given.
    fn listing(
        view: serde_json::Value,
        deliveries: serde_json::Value,
    ) -> dot_agent_deck::fleet_view_store::FleetViewList {
        serde_json::from_value(json!({
            "dispatchers": [{
                "dispatcher_pane_id": "p1",
                "agent_id": "1",
                "name": "dispatcher",
                "status": "idle",
                "view": view,
                "asked_at": null,
                "deliveries": deliveries
            }],
            "unowned_agents": []
        }))
        .expect("a daemon listing")
    }

    /// The webview's payload for `list`, and its length in bytes.
    fn admitted(
        list: dot_agent_deck::fleet_view_store::FleetViewList,
    ) -> (serde_json::Value, usize) {
        let dto = FleetViewsDto::admit("deck".into(), list);
        let text = serde_json::to_string(&dto).unwrap();
        (serde_json::from_str(&text).unwrap(), text.len())
    }

    /// Review of 2026-11-28, round 6, S1: a daemon that names a view by a
    /// 2 MiB identity has that view refused at the desktop; the identity
    /// never reaches the webview.
    #[test]
    fn a_two_mebibyte_view_id_is_refused_before_the_webview() {
        let huge = "a".repeat(2 * 1024 * 1024);
        let (wire, len) = admitted(listing(
            json!({"revision": 1, "view_id": huge, "composed_at": "2026-11-28T13:17:00Z", "messages": example_view()}),
            json!([]),
        ));
        let row = &wire["dispatchers"][0];
        assert_eq!(row["view"], serde_json::Value::Null);
        assert!(row["refused"].as_str().unwrap().contains("identity"));
        assert!(len < 4096, "the payload is {len} bytes");
    }

    /// Review of 2026-11-28, round 6, S1: a delivery whose state is 2 MiB of
    /// text reads `unknown`, and its text, detail and a dispatcher name past
    /// their bounds are cut; a delivery naming a malformed control is left out.
    #[test]
    fn a_giant_delivery_state_is_admitted_as_unknown_and_its_text_bounded() {
        let huge = "x".repeat(2 * 1024 * 1024);
        let mut list = listing(
            serde_json::Value::Null,
            json!([
                {"request_id": "r1", "source_component_id": "go", "text": huge, "detail": huge,
                 "sent_at": "2026-11-28T13:20:00Z", "state": huge, "message_id": huge, "revision": 1},
                {"request_id": "r2", "source_component_id": huge, "text": "t",
                 "sent_at": "2026-11-28T13:20:00Z", "state": "queued", "message_id": "m2", "revision": 1}
            ]),
        );
        list.dispatchers[0].name = huge.clone();
        list.dispatchers[0].status = huge.clone();
        list.unowned_agents = vec![huge.clone(), "p9".into()];
        let (wire, len) = admitted(list);
        let row = &wire["dispatchers"][0];
        assert_eq!(row["status"], "unknown");
        assert_eq!(
            row["name"].as_str().unwrap().chars().count(),
            FLEET_MAX_NAME_CHARS
        );
        let deliveries = row["deliveries"].as_array().unwrap();
        assert_eq!(
            deliveries.len(),
            1,
            "the malformed control's delivery is left out"
        );
        let delivery = &deliveries[0];
        assert_eq!(delivery["state"], "unknown");
        assert_eq!(delivery["messageId"], "");
        let text = delivery["text"].as_str().unwrap();
        assert_eq!(
            text.chars().count(),
            dot_agent_deck::fleet_view::MAX_SENT_TEXT_CHARS
        );
        assert!(text.ends_with('…'));
        assert!(delivery["detail"].as_str().unwrap().chars().count() <= FLEET_MAX_FACT_TEXT_CHARS);
        assert_eq!(wire["unownedAgents"], json!(["p9"]));
        assert!(len < 16 * 1024, "the payload is {len} bytes");
    }

    /// Review of 2026-11-28, round 6, B1: a button naming `{/x}` 500 times
    /// with a 2 MiB value at `/x` is refused by the desktop's run of the
    /// deck's validator, so the webview never expands it.
    #[test]
    fn an_amplifying_template_with_a_two_mebibyte_value_is_refused() {
        let template = "{/x}".repeat(500);
        let messages = json!([
            {"version": "1.0", "createSurface": {"surfaceId": "fleet", "catalogId": dot_agent_deck::fleet_view::CATALOG_ID}},
            {"version": "1.0", "updateComponents": {"surfaceId": "fleet", "components": [
                {"id": "root", "component": "Column", "children": ["x", "go"]},
                {"id": "x", "component": "TextField", "path": "/x"},
                {"id": "go", "component": "PromptButton", "agent": "dispatcher", "text": template}
            ]}},
            {"version": "1.0", "updateDataModel": {"surfaceId": "fleet", "path": "/x", "value": "a".repeat(2 * 1024 * 1024)}},
            {"version": "1.0", "updateDataModel": {"surfaceId": "fleet", "path": "/composedAt", "value": "2026-11-28T10:00:00Z"}}
        ]);
        let (wire, len) = admitted(listing(
            json!({"revision": 1, "view_id": "1-1-00ff", "composed_at": "2026-11-28T13:17:00Z", "messages": messages}),
            json!([]),
        ));
        let row = &wire["dispatchers"][0];
        assert_eq!(row["view"], serde_json::Value::Null);
        assert!(
            row["refused"]
                .as_str()
                .unwrap()
                .contains("larger than 256 KiB"),
            "{}",
            row["refused"]
        );
        assert!(len < 4096, "the payload is {len} bytes");

        // Within the byte bound, the 2000-character value the validator
        // allows still fills the template to a million characters: refused
        // by the expansion rule, naming the button.
        let mut messages = messages;
        messages[2]["updateDataModel"]["value"] = json!("a".repeat(2000));
        let (wire, _) = admitted(listing(
            json!({"revision": 1, "view_id": "1-1-00ff", "composed_at": "2026-11-28T13:17:00Z", "messages": messages}),
            json!([]),
        ));
        let refused = wire["dispatchers"][0]["refused"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            refused.contains("`go`") && refused.contains("could be 1000000 characters"),
            "{refused}"
        );
        assert!(refused.chars().count() <= FLEET_MAX_REFUSED_CHARS);
    }

    /// Review of 2026-11-28, round 6, B1/S1, as issue #2616 changed it: a
    /// component the catalog does not have no longer refuses the view; it
    /// reaches the webview only as the deck's placeholder, carrying nothing
    /// the view gave it but its id. A view the validator still refuses has
    /// its deck-checked facts go with it.
    #[test]
    fn a_view_with_an_unknown_component_never_passes_it_on() {
        let mut messages = example_view();
        let components = messages[1]["updateComponents"]["components"]
            .as_array_mut()
            .unwrap();
        components.push(json!({"id": "odd", "component": "Script", "src": "x"}));
        components[0]["children"]
            .as_array_mut()
            .unwrap()
            .push(json!("odd"));
        let (wire, _) = admitted(listing(
            json!({"revision": 1, "view_id": "1-1-00ff", "composed_at": "2026-11-28T13:17:00Z", "messages": messages.clone()}),
            json!([]),
        ));
        let row = &wire["dispatchers"][0];
        assert_eq!(row["refused"], serde_json::Value::Null, "{row}");
        assert_eq!(
            shown_components(row)["odd"],
            json!({"id": "odd", "component": FLEET_PLACEHOLDER_COMPONENT})
        );
        assert!(!row["view"].to_string().contains("Script"));

        let components = messages[1]["updateComponents"]["components"]
            .as_array_mut()
            .unwrap();
        components.push(json!({"id": "bare", "component": "Text"}));
        components[0]["children"]
            .as_array_mut()
            .unwrap()
            .push(json!("bare"));
        let (wire, _) = admitted(listing(
            json!({"revision": 1, "view_id": "1-1-00ff", "composed_at": "2026-11-28T13:17:00Z", "messages": messages}),
            json!([]),
        ));
        let row = &wire["dispatchers"][0];
        assert_eq!(row["view"], serde_json::Value::Null);
        assert!(
            row["refused"].as_str().unwrap().contains("needs `text`"),
            "{row}"
        );
        assert_eq!(row["checkedRefs"], json!({}));
    }
}
