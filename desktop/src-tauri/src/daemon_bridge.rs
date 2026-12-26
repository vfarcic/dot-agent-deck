use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use dot_agent_deck::daemon_attach::{
    DAEMON_START_POLL_TIMEOUT, spawn_daemon_serve_detached_with_exe,
};
use dot_agent_deck::daemon_client::{DaemonClient, Endpoint, EndpointIdentity, issue_command};
#[cfg(test)]
use dot_agent_deck::daemon_protocol::RunningAgentsSummary;
use dot_agent_deck::daemon_protocol::{
    AttachRequest, AttachResponse, ContractComparison, PROTOCOL_VERSION, compare_contract_breaks,
};
use dot_agent_deck::daemon_start::{DisconnectedReason, StartOutcome};
use dot_agent_deck::platform::ipc::IpcStream;
use tokio::sync::Mutex as AsyncMutex;

use crate::agent_view::AgentView;
use crate::dto::{
    BootstrapOptions, ConnectionStatus, DesktopAgent, DesktopConnection, DesktopSnapshot,
    DesktopTab, HostMetricsReportDto, deck_path_text, deck_wire_id, disconnected_snapshot_because,
    map_agent, observed_fleet, observed_fleet_decks, safe_message, selection_fields,
    unconfigured_fleet,
};
use crate::endpoint_tunnels::{EndpointTunnels, TunnelLease};

const DAEMON_POLL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone)]
pub(crate) struct HandshakeInfo {
    pub(crate) status: ConnectionStatus,
    pub(crate) error: Option<String>,
    /// The technical half of [`Self::error`]: the declared breaks by name, the
    /// protocol numbers on each side, the two build stamps. Kept out of the
    /// sentence a user reads and shown behind a disclosure instead.
    pub(crate) error_detail: Option<String>,
    pub(crate) server_protocol_version: Option<u32>,
    pub(crate) daemon_build_version: Option<String>,
    pub(crate) daemon_version: Option<String>,
    pub(crate) running_agent_count: Option<usize>,
    /// The protocol agreed and something ABOVE the wire did not, so an override
    /// is legitimate. Never set when the wire itself is incompatible.
    ///
    /// **Named for what used to set it.** Until issue #801 that was a build-stamp
    /// difference the two builds' release digits did not excuse. A build stamp
    /// now sets this — and refuses — never; what sets it is a declared contract
    /// break ([`contract_refusal`]). The name is kept because it is the key the
    /// webview switches `Connect anyway` on, and renaming it across the bridge
    /// would buy nothing this doc comment does not.
    pub(crate) build_stamp_mismatch_only: bool,
    /// The daemon refused the `Hello` itself (`ok: false`), whatever protocol
    /// number the refusal carried (issue #2663). Read before the protocol
    /// comparison, so `Test connection` names a refused handshake as
    /// `dot-agent-deck remote test` does; the banner's sentence for it is
    /// already the refusal's.
    pub(crate) hello_refused: bool,
    /// Why the project-aware surfaces are unavailable against this daemon, or
    /// `None` when they are available (PRD #741 M8).
    ///
    /// Derived from what the `Hello` reply **advertised**, never from a version
    /// digit or a build stamp — see [`project_actions_reason`].
    pub(crate) project_actions_reason: Option<String>,
    /// Why the New agent flow cannot start anything on this deck, or `None`
    /// when it can (PRD #1223) — see [`new_agent_reason`].
    pub(crate) new_agent_reason: Option<String>,
    /// Whether the deck honours the directory browser's listing options
    /// (issue #1240) — see [`listing_options`].
    pub(crate) listing_options: bool,
    /// PRD #2557: whether the deck advertised `fleet-view`.
    pub(crate) fleet_view: bool,
    /// PRD #2662: whether the deck advertised `cluster-deck`.
    pub(crate) cluster_deck: bool,
    /// Whether the deck advertised the wire stop (issue #1049), which is the
    /// only way to stop a remote deck — see [`stop_daemon_reason`].
    pub(crate) wire_stop: bool,
    /// Issue #1637: the daemon's hook-binary notices, from the same reply.
    pub(crate) hook_binary_notices: Vec<crate::dto::HookBinaryNoticeDto>,
    /// Issue #2330: the daemon's pending in-deck approval requests, from the
    /// same reply.
    pub(crate) trust_requests: Vec<crate::dto::TrustRequestDto>,
    /// PRD #1886 part B: the deck's one-time "Let agents stop the deck?"
    /// state, from the same reply. `None` from a deck that does not ask it.
    pub(crate) agent_permissions: Option<crate::dto::AgentPermissionsDto>,
}

/// An established link to one deck: the handshake that classified it, and a
/// client that will issue requests against it.
///
/// **PRD #741 M4(a): this is now HELD rather than rebuilt per call**, which is
/// the whole milestone. Before it, every `trusted_daemon()` ran the trust
/// `stat`, opened a connection, exchanged a `Hello`, dropped that connection and
/// minted a throwaway [`DaemonClient`] — so a `get_snapshot()` cost **two**
/// connections and the capability set captured from the handshake was discarded
/// a few microseconds later. See [`DaemonLinks`] for what is held and for what
/// is deliberately NOT held.
#[derive(Debug)]
pub(crate) struct TrustedDaemon {
    /// Shared, so the capability cache inside it (`Arc<Mutex<…>>` since PRD
    /// #819 M5) actually survives from one call to the next instead of being
    /// seeded and thrown away on every one.
    pub(crate) client: Arc<DaemonClient>,
    connection: DesktopConnection,
    /// The transport this link was established over (PRD #741 M7).
    ///
    /// Held, not borrowed, and that is rule 2 of `endpoint_tunnels`: a lease is
    /// an `Arc`, so the `ssh` child survives being dropped from the tunnel map
    /// until its last holder lets go. Without this field a selection change
    /// would tear the transport out from under a link that is still classified
    /// `Connected` and still serving requests — the handshake would describe a
    /// deck whose tunnel had already gone.
    ///
    /// Read only by [`Self::transport`], and otherwise held for its `Drop`
    /// order — which is why it keeps the leading underscore.
    _transport: Arc<TunnelLease>,
    /// When the handshake behind [`Self::connection`] was taken. Read by
    /// [`DaemonLinks::trusted`] against [`HANDSHAKE_REVALIDATE_INTERVAL`].
    established: Instant,
}

impl TrustedDaemon {
    pub(crate) fn require_compatible(&self) -> Result<(), String> {
        if self.connection.status == ConnectionStatus::Connected {
            return Ok(());
        }
        let error = self
            .connection
            .error
            .clone()
            .unwrap_or_else(|| "the daemon is not protocol-compatible".into());
        // PRD #1666 part 2 (`lifecycle/handshake/011`): a refusal on the attach
        // protocol names both numbers, in the words the TUI's refusal uses
        // (issue #405), so a user moving between the two clients reads the
        // same fact the same way.
        let client = self.connection.client_protocol_version;
        match self.connection.server_protocol_version {
            Some(server) if server != client => Err(format!(
                "{error} Not attaching: the daemon speaks attach protocol v{server}, but this app speaks v{client}."
            )),
            _ => Err(error),
        }
    }

    /// The classified handshake, for a caller assembling a snapshot from it.
    pub(crate) fn connection(&self) -> DesktopConnection {
        self.connection.clone()
    }

    /// A lease on the transport this link was established over (PRD #741 M9).
    ///
    /// # Why a caller may need one of its own
    ///
    /// A link is re-established every [`HANDSHAKE_REVALIDATE_INTERVAL`] and
    /// dropped outright on a selection change, so "the link held the tunnel
    /// while I was borrowing it" is an argument about timing rather than a
    /// guarantee. Anything that opens a **long-lived stream** over the
    /// transport — a terminal attach, whose write half outlives the request
    /// that created it by the life of the tile — has to hold the lease itself,
    /// or a selection change tears the `ssh` child out from under a session
    /// that is still streaming.
    ///
    /// PRD #741 M7 named that as a residual and left the argument standing; M9
    /// is the milestone that puts several tiles on a remote deck, so it becomes
    /// a type here. `terminal::TerminalSession` is the one holder.
    pub(crate) fn transport(&self) -> Arc<TunnelLease> {
        Arc::clone(&self._transport)
    }

    fn is_fresh(&self, now: Instant) -> bool {
        now.duration_since(self.established) < HANDSHAKE_REVALIDATE_INTERVAL
    }
}

/// How long a held handshake is trusted before it is taken again.
///
/// **A backstop, not the primary mechanism.** What actually detects a daemon
/// being replaced is the desktop's own persistent event subscription: a daemon
/// cannot be replaced without the old process dying, and its death breaks that
/// socket, which drops the watcher into its reconnect leg — and that leg calls
/// [`DaemonLinks::invalidate_all`] before it re-subscribes. Every route to a
/// replaced daemon passes through that death, whether the replacement came from
/// this app's Replace button, a `dot-agent-deck daemon restart` in a terminal,
/// or a crash plus some other client's lazy-spawn.
///
/// This interval exists because that argument depends on the watcher running
/// and on every invalidation site being wired, and neither is something a
/// reader should have to take on trust. With it, the strongest claim needed is
/// the bounded one: **the classification is never more than five seconds old**.
///
/// Five seconds against the watcher's 150 ms coalesce floor means the handshake
/// stops being ~6.7 connections/second and becomes 0.2 — a 97% cut — and it can
/// hold stale only fields that change when the daemon is replaced. The two that
/// would have been user-visible are both excluded rather than argued about:
/// `running_agent_count` is refreshed from the `ListAgents` reply that
/// `get_snapshot` already fetches (see there), and a **refused** classification
/// is not held at all (see [`DaemonLinks::trusted`]).
pub(crate) const HANDSHAKE_REVALIDATE_INTERVAL: Duration = Duration::from_secs(5);

/// The established links, keyed by endpoint — PRD #741 M4(a), held in
/// `DesktopState`.
///
/// # What is held, and what a connection here is NOT
///
/// **Not a socket.** The obvious reading of "hold the connection open" is a
/// request socket kept alive across calls, and that is not reachable from the
/// client at all: the daemon's `handle_connection` reads exactly ONE frame,
/// dispatches it, writes the reply and returns, so the connection closes.
/// Measured rather than read off the source — a second `KIND_REQ` on an
/// already-answered connection gets `EPIPE` on the write and EOF on the read,
/// with the daemon's own concurrent-client gauge already back at zero. A held
/// request socket therefore needs `handle_connection` to LOOP, which is a
/// same-wire/different-meaning protocol change and out of this milestone.
///
/// **So what is held is the handshake**, which is the part that was being
/// re-done per request batch rather than per connection — the thing a handshake
/// is for. Concretely, per endpoint: the classified [`DesktopConnection`], the
/// capability set captured from the `Hello` reply, and the trust `stat` that
/// precedes both. A `get_snapshot()` goes from **two** connections to **one**;
/// measured at ten refreshes in
/// `tests::ten_refreshes_cost_one_handshake_and_ten_listings`, which reports 11
/// connections against the 20 the same test reports with reuse disabled.
///
/// And only a **connected** classification is held — see [`Self::trusted`].
///
/// # Why keyed by endpoint when only one is selectable
///
/// PRD #741 M9 makes the endpoint a user choice and #742 shows several decks at
/// once. Keying now costs one `HashMap` and means neither of those is a
/// retrofit of this type; a single held link would have to be torn out.
///
/// # The multiplexing decision, which is issue #745's deliverable
///
/// **Decided: the two streaming structs are NOT multiplexed, and ssh is the
/// reason that is affordable.** `EventSubscription` and `AttachConnection` keep
/// one connection each, so a desktop showing N terminal tiles holds N+1
/// long-lived connections plus one short-lived one per refresh. Four things
/// decided it:
///
/// 1. **The population of one, which PRD #742 M3 makes a population of N — per
///    DECK, not per stream.** There is one `EventSubscription` per *observed
///    deck* (`DesktopState::start_watcher_once_for` guarantees one watcher per
///    deck, and `retain_watchers` ends a departed deck's), and each one is a
///    connection to a **different daemon**. Multiplexing is a thing you do to
///    several streams sharing one peer, so a set of one-per-peer is exactly as
///    un-muxable at N decks as it was at one; what grows is the connection count
///    this doc comment already prices below, not the muxing case.
///
/// 2. **Muxing attach streams is a WIRE change, not a refactor.** The frame
///    header is five bytes: one kind byte and a four-byte big-endian length
///    (`daemon_protocol::read_frame`). There is no stream id, so two attaches
///    sharing a socket could not be told apart. Adding one means a new header
///    shape, a `PROTOCOL_VERSION` bump and a compatibility break for every
///    client/daemon pair — categorically larger than the whole of M4(a).
///
/// 3. **It would need the daemon-side request loop anyway.** The same
///    `handle_connection` fact above applies: a connection is dedicated to one
///    attach for the life of that attach.
///
/// 4. **And the remote case, which is the one this PRD is for, already has
///    multiplexing underneath.** Under DECISION 1A a remote deck is reached
///    through `ssh -L` forwarding a Unix socket. Each connection to a forwarded
///    socket opens a new SSH *channel* on the existing SSH transport, not a new
///    TCP connection — the SSH protocol multiplexes channels over one connection
///    by construction. So N attach streams cost N channels over one TCP session
///    and one authentication, not N round trips of setup. Re-implementing
///    multiplexing at the attach-protocol layer would buy a channel count and
///    pay for it with a wire break.
///
/// **What that costs, stated rather than waved at.** A fleet view showing many
/// agents at once (#742) holds one connection per visible tile, and the daemon
/// holds one `handle_connection` task per tile with it. That is a file-descriptor
/// and task cost linear in tiles on both sides, and it is the number to watch if
/// #742 ever shows tens of live terminals. It is not a *latency* cost, which is
/// what M4 was opened about: the streams are established once and then carry
/// frames, so nothing about them is paid per refresh.
///
/// # Concurrency — one gate per deck, and the map lock held across nothing
///
/// **This inverted at PRD #742 M3, and the old comment said so in advance.** It
/// used to be one async mutex over the whole map, *held across establishment*,
/// and its own justification ended "a deck that is not answering queues the
/// other callers behind one connect timeout rather than giving each its own,
/// which is also the better of the two". That is true while the queued callers
/// are other users of the *same* deck. At N decks the callers queued behind an
/// unreachable deck's connect are **other decks**, and the desktop's whole fleet
/// stops updating because one machine is down — PRD #742 success criterion 2,
/// and the one risk the PRD says can make it fail its own headline.
///
/// So establishment is serialised **per deck** instead, by a gate keyed the same
/// way the map is, and the map's own lock is now held only for the two lookups
/// around it. Both halves of the original property survive:
///
/// - *Concurrent first-uses of ONE deck still collapse into ONE handshake.* The
///   second caller waits on that deck's gate, and by the time it gets in the
///   first caller has already published its link, so it takes the cache-hit path
///   rather than handshaking again.
/// - *Two callers on DIFFERENT decks never wait for each other*, because they
///   hold different gates and neither holds the map across a connect.
///
/// Pinned by [`tests::an_unresponsive_deck_does_not_queue_another_decks_handshake`]
/// and [`tests::a_held_link_is_reused_and_costs_one_handshake`] respectively.
///
/// The gate map is a **`std::sync::Mutex`** and is never held across an `await`:
/// it hands out an `Arc` and is released. That is what keeps `clippy::await_holding_lock`
/// honest here rather than allowed.
///
/// # Publishing — the half the split gave up, put back (PRD #742 M8)
///
/// The whole-map lock did a second job nobody replaced: it excluded
/// [`Self::invalidate_all`] *for the duration of an establishment*. The per-deck
/// gate does not — `invalidate_all` takes the map lock and nothing else — and a
/// deck being established has no entry to clear, so an invalidation landing
/// mid-handshake is followed by the establishment publishing the very link it
/// meant to forget. [`EndpointTunnels::acquire`] has the same shape and the same
/// remedy; `crate::generation` is the shared mechanism and carries the
/// reasoning.
///
/// **What the compare covers, stated exactly rather than generally.**
/// [`Self::trusted`] reads the epoch before establishing and compares it under
/// the same map lock it inserts under — so against `invalidate_all`, which bumps
/// under that lock, the two are serialised and the result is exact: either the
/// insert lands first and the `clear()` removes it, or the bump lands first and
/// the insert is refused. `EndpointTunnels`' own three teardowns bump under the
/// *tunnel* map's lock instead, so against those this compare is conservative
/// rather than atomic. It does not need to be: this map's teardown is
/// `invalidate_all`, and a link that outlives a tunnel `release` was already the
/// designed behaviour — [`TrustedDaemon`] holds its own lease exactly so a
/// classified link cannot describe a deck whose transport has gone. The path F1
/// is about is covered either way, because `retarget_selection` calls
/// `invalidate_all` and `EndpointTunnels::retain` in consecutive statements.
pub(crate) struct DaemonLinks {
    links: AsyncMutex<HashMap<EndpointIdentity, Arc<TrustedDaemon>>>,
    /// One establishment gate per deck — see this type's *Concurrency* section.
    ///
    /// Empty of state by design: the gate carries nothing, it only says whose
    /// turn it is to handshake for that deck. Which is why [`Self::gate`] may
    /// drop any gate nobody is holding without coordinating with anyone.
    gates: std::sync::Mutex<HashMap<EndpointIdentity, Arc<AsyncMutex<()>>>>,
    /// The live transports (PRD #741 M7).
    ///
    /// **This is a field of `DesktopState`, shared here by `Arc` — it is not a
    /// field of [`TrustedDaemon`], and that distinction is the whole of M5's
    /// deferred design decision.** A `TrustedDaemon` is rebuilt every
    /// [`HANDSHAKE_REVALIDATE_INTERVAL`], so a tunnel owned by one would
    /// re-authenticate ssh every five seconds; the map outlives every link in
    /// it. Establishment is simply where a transport happens to be needed, so
    /// this type holds a handle to the map rather than owning the tunnels'
    /// lifecycle — the teardown triggers are commands, and they reach the same
    /// map through `DesktopState::tunnels`.
    tunnels: Arc<EndpointTunnels>,
    /// Total handshakes performed, for tests and for the milestone's
    /// before/after measurement. Never read by production logic.
    handshakes: AtomicUsize,
    // Per-instance clock seam. No process environment or global clock changes.
    #[cfg(test)]
    test_cache_age: std::sync::Mutex<Option<Duration>>,
    #[cfg(test)]
    test_cache_lookups: std::sync::Mutex<Vec<Duration>>,
    /// Issue #1490: the last answer to "why is this remote deck not
    /// connected?", by deck. Asking costs ssh round trips, so the deck's
    /// watcher asks at most every [`REMOTE_REASON_TTL`] and every snapshot
    /// reads the stored answer; a local deck is asked afresh each time, since
    /// asking is one connect on its socket.
    reasons: std::sync::Mutex<HashMap<EndpointIdentity, StoredReason>>,
    /// PRD #1666 part 2 (`lifecycle/handshake/011`): how many times
    /// [`Self::invalidate`] has run for each deck. [`Self::trusted`] reads it
    /// before it handshakes and publishes only if it has not moved, so a
    /// handshake that was already in flight when its deck was distrusted
    /// cannot hold the old classification afterwards. Bumped and compared
    /// under the `links` lock, so the two are exact against each other, as
    /// `invalidate_all`'s epoch is.
    invalidations: std::sync::Mutex<HashMap<EndpointIdentity, u64>>,
}

/// How long a remote deck's stored [`DisconnectedReason`] stands before its
/// watcher asks the host again.
pub(crate) const REMOTE_REASON_TTL: Duration = Duration::from_secs(15);

/// One deck's stored answer.
#[derive(Debug, Clone, Default)]
struct StoredReason {
    reason: Option<DisconnectedReason>,
    checked_at: Option<Instant>,
    /// A check is running; a second one waits for it rather than starting.
    checking: bool,
    /// Bumped by [`DaemonLinks::forget_reason`] — around every start. A check
    /// or an unconnected snapshot begun under an older generation describes
    /// the deck from before that start, so it is neither stored nor emitted
    /// (PR #1623 review): otherwise a remote check that began before the start
    /// finished could land its "not running" after the connected snapshot.
    generation: u64,
}

/// A remote check in flight: clears its stored reason's `checking` flag when
/// dropped, so a cancelled check does not block every later one (issue #1490).
/// Only its own generation's flag: a check superseded by a start must not
/// clear the flag of the check that began after it.
struct CheckInFlight<'a> {
    links: &'a DaemonLinks,
    key: EndpointIdentity,
    generation: u64,
}

impl Drop for CheckInFlight<'_> {
    fn drop(&mut self) {
        if let Some(stored) = self.links.stored_reasons().get_mut(&self.key)
            && stored.generation == self.generation
        {
            stored.checking = false;
        }
    }
}

impl Default for DaemonLinks {
    fn default() -> Self {
        Self {
            links: AsyncMutex::new(HashMap::new()),
            gates: std::sync::Mutex::new(HashMap::new()),
            tunnels: Arc::new(EndpointTunnels::default()),
            handshakes: AtomicUsize::new(0),
            #[cfg(test)]
            test_cache_age: std::sync::Mutex::new(None),
            #[cfg(test)]
            test_cache_lookups: std::sync::Mutex::new(Vec::new()),
            reasons: std::sync::Mutex::new(HashMap::new()),
            invalidations: std::sync::Mutex::new(HashMap::new()),
        }
    }
}

impl DaemonLinks {
    /// The gate [`DaemonLinks::trusted`] waits on for `endpoint`, so a test
    /// can hold it and make acquiring the link slow.
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn establishment_gate_for_test(&self, endpoint: &Endpoint) -> Arc<AsyncMutex<()>> {
        self.gate(&endpoint.identity())
    }

    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn pin_cache_age_for_test(&self, age: Duration) {
        *self.test_cache_age.lock().unwrap() = Some(age);
    }

    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn assert_fresh_cache_clock_for_test(&self) {
        assert_eq!(
            *self.test_cache_age.lock().unwrap(),
            Some(Duration::ZERO),
            "stale-cache reproduction must stay inside the five-second cache lifetime"
        );
        assert!(
            self.test_cache_lookups
                .lock()
                .unwrap()
                .iter()
                .all(|age| *age == Duration::ZERO),
            "a cached lookup aged out: expiry is not evidence of EOF invalidation"
        );
    }

    /// Why `endpoint`'s deck is not connected (issue #1490). A local deck is
    /// asked now; a remote one answers from what its watcher last stored, or
    /// "not checked yet" before the first answer.
    pub(crate) async fn disconnected_reason(&self, endpoint: &Endpoint) -> DisconnectedReason {
        match endpoint {
            Endpoint::Local(local) => dot_agent_deck::daemon_start::probe_local(local).await,
            // PRD #2662 M9b: why its `kubectl port-forward` is not up, a
            // missing `kubectl` included, or that it is being opened.
            Endpoint::Cluster(deck) => cluster_disconnected_reason(
                &deck.name,
                self.tunnels.cluster_problem(endpoint).await,
            ),
            Endpoint::Remote(_) => self
                .stored_reasons()
                .get(&endpoint.identity())
                .and_then(|stored| stored.reason.clone())
                .unwrap_or_else(|| {
                    DisconnectedReason::not_checked_yet(&dot_agent_deck::daemon_start::host_label(
                        endpoint,
                    ))
                }),
        }
    }

    /// Ask a remote deck's host why it is not connected, unless an answer
    /// younger than [`REMOTE_REASON_TTL`] is stored or a check is already
    /// running. Returns whether it asked, so the caller knows a new snapshot
    /// has something new to say. A local deck is never asked here.
    pub(crate) async fn refresh_disconnected_reason(&self, endpoint: &Endpoint) -> bool {
        self.refresh_disconnected_reason_with(endpoint, |remote| {
            let endpoint = Endpoint::Remote(remote.clone());
            match remote_deck_for(&endpoint, &remote) {
                Ok(deck) => dot_agent_deck::daemon_start::probe_remote(&deck),
                Err(error) => DisconnectedReason::Unknown(deck_list_problem(
                    &endpoint,
                    dot_agent_deck::daemon_start::StartFailure::CheckFailed,
                    error,
                )),
            }
        })
        .await
    }

    /// [`Self::refresh_disconnected_reason`], asking the host with `probe`
    /// (run on the blocking pool) — a test's stand-in for the ssh check.
    ///
    /// The answer is stored, and `true` returned, only when no start has
    /// begun or ended since the check began (its generation still stands).
    async fn refresh_disconnected_reason_with(
        &self,
        endpoint: &Endpoint,
        probe: impl FnOnce(dot_agent_deck::daemon_client::RemoteEndpoint) -> DisconnectedReason
        + Send
        + 'static,
    ) -> bool {
        let Endpoint::Remote(remote) = endpoint else {
            return false;
        };
        let key = endpoint.identity();
        let generation = {
            let mut reasons = self.stored_reasons();
            let stored = reasons.entry(key.clone()).or_default();
            let fresh = stored
                .checked_at
                .is_some_and(|at| at.elapsed() < REMOTE_REASON_TTL);
            if stored.checking || fresh {
                return false;
            }
            stored.checking = true;
            stored.generation
        };
        // Clears `checking` however this future ends — including being
        // dropped at the await below when its watcher is aborted, which would
        // otherwise leave the flag set for every later watcher, since the
        // stored reasons outlive any one of them.
        let _checking = CheckInFlight {
            links: self,
            key: key.clone(),
            generation,
        };
        let asked = tokio::task::spawn_blocking({
            let remote = remote.clone();
            move || probe(remote)
        })
        .await;
        let reason = asked.unwrap_or_else(|error| {
            DisconnectedReason::Unknown(dot_agent_deck::daemon_start::StartProblem {
                failure: dot_agent_deck::daemon_start::StartFailure::CheckFailed,
                message: "The app could not tell whether a daemon is running there.".into(),
                detail: Some(error.to_string()),
            })
        });
        let mut reasons = self.stored_reasons();
        let stored = reasons.entry(key).or_default();
        if stored.generation != generation {
            // A start began or ended while the host was asked: the answer
            // describes the deck from before it.
            return false;
        }
        stored.reason = Some(reason);
        stored.checked_at = Some(Instant::now());
        true
    }

    /// Record `reason` as `endpoint`'s answer, asked now — a test's stand-in
    /// for a check that answered.
    #[cfg(test)]
    pub(crate) fn store_reason(&self, endpoint: &Endpoint, reason: DisconnectedReason) {
        let mut reasons = self.stored_reasons();
        let stored = reasons.entry(endpoint.identity()).or_default();
        stored.reason = Some(reason);
        stored.checked_at = Some(Instant::now());
        stored.checking = false;
    }

    /// Forget `endpoint`'s stored answer — around a start, so the next
    /// disconnect is asked about rather than answered from before it — and
    /// supersede every check and unconnected snapshot still in flight for it
    /// (see [`StoredReason::generation`]).
    pub(crate) fn forget_reason(&self, endpoint: &Endpoint) {
        let mut reasons = self.stored_reasons();
        let stored = reasons.entry(endpoint.identity()).or_default();
        *stored = StoredReason {
            generation: stored.generation.wrapping_add(1),
            ..StoredReason::default()
        };
    }

    /// `endpoint`'s current reason generation: what an unconnected snapshot
    /// reads before it is built, and hands back to [`Self::if_current`].
    pub(crate) fn reason_generation(&self, endpoint: &Endpoint) -> u64 {
        self.stored_reasons()
            .get(&endpoint.identity())
            .map_or(0, |stored| stored.generation)
    }

    /// Run `emit` only if no start has begun or ended for `endpoint` since
    /// `generation` was read, and return whether it ran. Held under the same
    /// lock [`Self::forget_reason`] bumps under, so an unconnected snapshot is
    /// either emitted before a start's connected one or not at all.
    pub(crate) fn if_current(
        &self,
        endpoint: &Endpoint,
        generation: u64,
        emit: impl FnOnce(),
    ) -> bool {
        let reasons = self.stored_reasons();
        let current = reasons
            .get(&endpoint.identity())
            .map_or(0, |stored| stored.generation);
        if current != generation {
            return false;
        }
        emit();
        true
    }

    fn stored_reasons(&self) -> std::sync::MutexGuard<'_, HashMap<EndpointIdentity, StoredReason>> {
        self.reasons
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The link for `endpoint`, establishing one if there is none or the held
    /// one has aged past [`HANDSHAKE_REVALIDATE_INTERVAL`].
    ///
    /// A failed establishment removes any held link first, so a stale
    /// classification is never returned after the deck behind it stopped
    /// answering.
    ///
    /// PRD #742 M3: serialised **per deck** rather than over the whole map — see
    /// this type's *Concurrency* section for what that keeps and what it fixes.
    pub(crate) async fn trusted(&self, endpoint: &Endpoint) -> Result<Arc<TrustedDaemon>, String> {
        let key = endpoint.identity();
        // PRD #742 M8: read before the gate and before the lookup, so every
        // teardown that could make this deck unwanted lands inside the window
        // the publish below compares across. See this type's *Publishing*
        // section for which of them that compare is exact against.
        let wanted_at = self.tunnels.generation().current();
        // Held across the establishment below, and it is this deck's alone.
        let gate = self.gate(&key);
        let _establishing = gate.lock().await;
        {
            let mut links = self.links.lock().await;
            if let Some(held) = links.get(&key) {
                let now = Instant::now();
                #[cfg(test)]
                let now = self.test_cache_age.lock().unwrap().map_or(now, |age| {
                    self.test_cache_lookups.lock().unwrap().push(age);
                    held.established + age
                });
                if held.is_fresh(now) {
                    return Ok(Arc::clone(held));
                }
            }
            // Removed BEFORE the handshake and while nothing else can be
            // establishing for this deck, so a stale classification is never
            // readable during the window in which it is being replaced.
            links.remove(&key);
        }
        // Read after the removal, under no lock `invalidate` waits on, and
        // compared at the publish below under the `links` lock it bumps under.
        let invalidated_at = self.invalidation_epoch(&key);
        let established = Arc::new(establish(endpoint, &self.tunnels).await?);
        self.handshakes.fetch_add(1, Ordering::Relaxed);
        let mut links = self.links.lock().await;
        // **Only a CONNECTED classification is held.** A refusal is the one
        // verdict you want re-checked rather than cached, and there is a
        // user-visible reason as well as a principled one: on the incompatible
        // path the snapshot's `running_agent_count` comes from the handshake
        // (there is no `ListAgents` to read it off), and it is what gates the
        // **Replace daemon** button — the webview shows it only once the old
        // daemon reports zero live agents. Holding that number would make the
        // button appear up to `HANDSHAKE_REVALIDATE_INTERVAL` late instead of
        // within the watcher's 1 s retry, which is exactly the kind of
        // user-visible change PRD #741's M1–M4 are not supposed to make.
        //
        // Nothing is lost. The refusal paths refresh at the watcher's 1 s
        // `WATCH_RETRY_DELAY`, not at the 150 ms coalesce floor, so they were
        // never what this milestone was about; the connected path is the one
        // running 6.667 times a second and it is held in full.
        //
        // PRD #742 M8: and only while the deck is still wanted. `invalidate_all`
        // and `EndpointTunnels`' three teardowns bump the epoch read on the way
        // in; a link published behind one of those would hold a `DaemonClient`,
        // its captured capability set and — through `establish` — a lease on an
        // `ssh` child, for a deck nothing observes. Returning the link without
        // holding it is the right fallback: the caller gets its answer and
        // everything it stands on dies with the request.
        //
        // PRD #1666 part 2: and only if this deck was not distrusted while the
        // handshake ran — a terminal stream that ended meanwhile says the
        // daemon this reply came from may already have been replaced.
        if established.connection.status == ConnectionStatus::Connected
            && self.tunnels.generation().current() == wanted_at
            && self.invalidation_epoch(&key) == invalidated_at
        {
            links.insert(key, Arc::clone(&established));
        }
        Ok(established)
    }

    /// This deck's establishment gate, minting one if it has none.
    ///
    /// A `std::sync::Mutex` held for exactly this lookup and released before the
    /// caller awaits on what it returns — the gate is the thing awaited, never
    /// the map that stores it.
    ///
    /// **It also forgets gates nobody is holding**, which is what keeps this map
    /// bounded by the decks currently in play rather than by every address a
    /// user has ever typed into the endpoints panel (each edit mints a new
    /// [`EndpointIdentity`]). Safe without coordinating with anyone, and for a
    /// reason that is a property rather than a hope: a gate whose `Arc` strong
    /// count is 1 is held by this map alone, so no caller is waiting on it or
    /// inside it — and no caller can be *taking* a clone concurrently, because
    /// cloning happens here, under this same lock.
    fn gate(&self, key: &EndpointIdentity) -> Arc<AsyncMutex<()>> {
        let mut gates = self
            .gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        gates.retain(|held, gate| held == key || Arc::strong_count(gate) > 1);
        Arc::clone(gates.entry(key.clone()).or_default())
    }

    /// The shared transport map, for `DesktopState` and for the commands that
    /// tear a tunnel down (PRD #741 M7).
    pub(crate) fn tunnels(&self) -> Arc<EndpointTunnels> {
        Arc::clone(&self.tunnels)
    }

    /// Forget the link for `endpoint`, so the next [`Self::trusted`] handshakes
    /// again.
    ///
    /// PRD #1666 part 2: and supersede a handshake for it already in flight,
    /// which would otherwise hold its classification after this returns (the
    /// `invalidations` field).
    pub(crate) async fn invalidate(&self, endpoint: &Endpoint) {
        let key = endpoint.identity();
        let mut links = self.links.lock().await;
        {
            let mut invalidations = self
                .invalidations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let epoch = invalidations.entry(key.clone()).or_default();
            *epoch = epoch.wrapping_add(1);
        }
        links.remove(&key);
    }

    /// How many times `key` has been [`Self::invalidate`]d.
    fn invalidation_epoch(&self, key: &EndpointIdentity) -> u64 {
        self.invalidations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
            .copied()
            .unwrap_or(0)
    }

    /// Forget every link. Used where the reason to distrust the held state is
    /// not specific to one deck — the watcher losing its event stream, and the
    /// in-app build-mismatch allowance, whose entire effect is that the
    /// handshake must be classified again.
    ///
    /// **It also bumps the live set's epoch** (PRD #742 M8), which is the half a
    /// `clear()` cannot do: a deck whose establishment is in flight has no entry
    /// to clear, so without this it would publish its link *after* the
    /// invalidation that was meant to forget it. The epoch lives on
    /// [`EndpointTunnels`] and is shared with it — see that type's field comment
    /// for why one counter serves both maps.
    pub(crate) async fn invalidate_all(&self) {
        let mut links = self.links.lock().await;
        self.tunnels.generation().bump();
        links.clear();
    }

    /// How many links this map holds. Test-only, like [`Self::handshake_count`]:
    /// PRD #742 M8 needs to assert that an establishment did NOT publish, and
    /// "the map is empty" is the direct statement of that, where a second
    /// `trusted()` re-handshaking is an inference from it.
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) async fn held(&self) -> usize {
        self.links.lock().await.len()
    }

    /// [`Self::held`] from synchronous code, such as a publish callback;
    /// `None` while someone else holds the map.
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn held_now(&self) -> Option<usize> {
        self.links.try_lock().ok().map(|links| links.len())
    }

    /// How many handshakes have been performed since this store was created.
    ///
    /// Test-only, and deliberately: it is how the reuse tests assert that a
    /// held link did not re-handshake, and no production path has a reason to
    /// ask. The counter itself is unconditional so the field's cost is the same
    /// in both builds.
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn handshake_count(&self) -> usize {
        self.handshakes.load(Ordering::Relaxed)
    }
}

/// How many break names a refusal sentence prints before it starts counting.
///
/// Four, because the sentence is read on a connection banner rather than in a
/// log: a build is normally one or two breaks behind, and a list long enough to
/// need scrolling has stopped telling the reader anything the count does not.
const MAX_NAMED_BREAKS: usize = 4;

/// The break names for one side of a divergence, bounded and charset-checked.
///
/// # Why a peer's entries are not rendered as they arrive
///
/// One of the two lists is peer-supplied. `this_build_lacks` is what the deck
/// declared and this build does not, so every string in it came off the wire —
/// and the connection banner scrubs its sentence with [`safe_message`], which
/// removes general category `Cc` and lets `Cf`, the **bidi** controls, through.
/// That is PRD #741 final audit F4's finding about `build_version`, which is
/// rendered into the same sentence; a new unvalidated wire string beside it
/// would re-open exactly that. A hostile or merely broken daemon can also send a
/// list of any length the 16 MiB frame cap allows, which is a banner nobody can
/// read.
///
/// So an entry is printed only when it matches the shape
/// [`dot_agent_deck::daemon_protocol::CONTRACT_BREAKS`] declares — ASCII digits,
/// lower-case letters and `-`, which cannot hold a control or a bidi byte — and
/// at most [`MAX_NAMED_BREAKS`] of them are printed. Everything else is reported
/// as a count, which is the honest thing to say about a name this app is not
/// willing to show.
///
/// **Applied to BOTH lists although only one needs it.** `peer_lacks` is
/// `CONTRACT_BREAKS.difference(peer)`, so it is a subset of this build's own
/// compiled-in strings and is well-formed by construction. Bounding it too costs
/// nothing and means an edit that later swaps which side is which cannot
/// silently re-open the hole.
fn named_breaks(breaks: &[String]) -> String {
    fn is_declared_shape(entry: &str) -> bool {
        !entry.is_empty()
            && entry.len() <= 64
            && entry
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    }

    let printable: Vec<&str> = breaks
        .iter()
        .map(String::as_str)
        .filter(|entry| is_declared_shape(entry))
        .take(MAX_NAMED_BREAKS)
        .collect();
    let unprinted = breaks.len() - printable.len();
    match (printable.is_empty(), unprinted) {
        (true, count) => format!("{count} break(s) it did not name in a readable form"),
        (false, 0) => printable.join(", "),
        (false, count) => format!("{}, and {count} more", printable.join(", ")),
    }
}

/// Why the build stamp no longer decides anything, and what does (issue #801).
///
/// # The three layers, kept apart
///
/// | question | mechanism | where |
/// |---|---|---|
/// | can we decode each other's frames at all? | [`PROTOCOL_VERSION`] | exact equality, first, never bypassable |
/// | do we agree what the fields MEAN? | the declared contract breaks | [`contract_refusal`] |
/// | may I use *this* verb? | the `Hello` reply's advertised capability set | [`project_actions_reason`] |
/// | are we the same build? | the git-describe stamp | **nothing — reported, never classified** |
///
/// # What the stamp was measuring, and why it had to stop
///
/// `git describe` reports the nearest tag **reachable from HEAD**, and a tag is
/// applied by the release workflow *after* the content it names has landed. So a
/// branch cut in between describes as the PREVIOUS release while being
/// functionally the new one, and the comparison reports a difference between two
/// trees that are byte-identical. Measured on issue #801: a branch whose
/// `git diff v0.39.0 HEAD -- src/` was **empty** was refused with
/// `build mismatch: desktop is 0.38.0-gfa02054-dirty, daemon is 0.39.0-g1ea0fe7`.
///
/// Reading the release digits off that stamp instead — which is what this module
/// did until now, via a `compatibility_key` over `0.MINOR` — is the same
/// measurement with fewer characters: `0.38` comes off the same `git describe`.
/// It narrowed the false positive to a minor boundary rather than removing it,
/// and a minor boundary is exactly where the interesting case lives.
///
/// # Nothing is lost by retiring it, and one thing is gained
///
/// While `0.x` only a **declared** break bumps the minor
/// (`docs/develop/versioning.md`), so the digit comparison could only ever
/// refuse across a break somebody had already written a `changelog.d/*.breaking.md`
/// fragment for. [`dot_agent_deck::daemon_protocol::CONTRACT_BREAKS`] is that
/// same declaration, read from the contract's own source instead of from a tag —
/// so it refuses the same pairs, minus the tag-timing error, and **plus** the
/// pairs a digit cannot reach at all: a break declared on an unreleased branch
/// has no minor to move yet, and used to read as compatible with the release it
/// was cut from.
///
/// # What is still NOT detectable, stated rather than implied
///
/// An **undeclared** semantic break. If the author does not write the fragment
/// and does not append the entry, no mechanism here sees it — the verb is still
/// advertised and still answers, and the wire shape is unchanged. The stamp did
/// not see it either (an undeclared break bumps only the patch, which the digit
/// comparison passed), so this is a residual carried over rather than one
/// introduced. What stands behind it is CLAUDE.md rule 12's cross-version manual
/// test, run before such a change merges, and the fragment its outcome demands.
///
/// # The deck kind no longer changes the answer
///
/// PRD #741 M8 split the policy by kind because a stamp difference against a
/// **remote** deck was noise the user could not act on — the remedy it offered,
/// Replace daemon, means terminating a daemon on a host you do not own, and that
/// button is disabled there anyway. That reasoning was right about the stamp and
/// is now moot: the stamp refuses nobody, of either kind. A **declared contract
/// break** is not noise — it is the one signal that says these two builds cannot
/// safely interoperate — so it refuses for both kinds, and `Connect anyway`
/// (PR #779) is the escape hatch it leaves, for both kinds.
///
/// # What this function returns
///
/// The refusal — which side is older, and the technical detail — for a deck a
/// declared break separates this build from, or `None` when there is nothing to refuse — which covers both "we agree" and
/// "this build predates the declaration and there is nothing to compare"
/// ([`ContractComparison::Undeclared`], whose own doc states what that costs).
///
/// The direction decides what the user is told to do, because the two
/// directions call for different actions: a deck that lacks breaks this build
/// has is the older of the two, and a deck that has breaks this build lacks
/// means the app is the stale one. The break NAMES are not something a user can
/// act on, so they go to the [`ContractRefusal::detail`] the screens show behind
/// a disclosure, never into the sentence (CLAUDE.md rule 21).
fn contract_refusal(response: &AttachResponse) -> Option<ContractRefusal> {
    let (peer_lacks, this_build_lacks) =
        match compare_contract_breaks(response.contract_breaks.as_deref()) {
            ContractComparison::Undeclared | ContractComparison::Agreed => return None,
            ContractComparison::Diverged {
                peer_lacks,
                this_build_lacks,
            } => (peer_lacks, this_build_lacks),
        };
    let mut detail = Vec::new();
    if !peer_lacks.is_empty() {
        detail.push(format!(
            "The daemon lacks these declared compatibility breaks: {}.",
            named_breaks(&peer_lacks)
        ));
    }
    if !this_build_lacks.is_empty() {
        detail.push(format!(
            "This app lacks these declared compatibility breaks: {}.",
            named_breaks(&this_build_lacks)
        ));
    }
    detail.push(format!("Both sides speak protocol {PROTOCOL_VERSION}."));
    Some(ContractRefusal {
        older: OlderSide::from_lacks(!peer_lacks.is_empty(), !this_build_lacks.is_empty()),
        detail: detail.join(" "),
    })
}

/// A declared break between the two builds: who is older, in the user's terms,
/// and the technical facts behind it.
struct ContractRefusal {
    older: OlderSide,
    detail: String,
}

/// Which of the two builds a user should update — the one thing about a refused
/// connection they can act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OlderSide {
    Daemon,
    App,
    /// Each side has a change the other lacks: two branches, typically.
    Neither,
}

impl OlderSide {
    fn from_lacks(daemon_lacks: bool, app_lacks: bool) -> Self {
        match (daemon_lacks, app_lacks) {
            (true, false) => Self::Daemon,
            (false, true) => Self::App,
            _ => Self::Neither,
        }
    }

    /// From the two protocol numbers. A daemon that reports none predates the
    /// field, so it is the older one.
    fn from_protocol(reported: Option<u32>) -> Self {
        match reported {
            Some(version) if version > PROTOCOL_VERSION => Self::App,
            Some(version) if version == PROTOCOL_VERSION => Self::Neither,
            _ => Self::Daemon,
        }
    }

    fn who(self) -> &'static str {
        match self {
            Self::Daemon => "This daemon is older than this app",
            Self::App => "This app is older than the daemon",
            Self::Neither => "This daemon and this app are different versions",
        }
    }

    fn remedy(self) -> &'static str {
        match self {
            Self::Daemon => "Update the daemon to this app's version.",
            Self::App => "Update the app to the daemon's version.",
            Self::Neither => "Run the same version of both.",
        }
    }
}

/// The verbs the desktop's project-aware surfaces need (PRD #819 M6).
///
/// All four, because the surface is one flow: list or resolve a project, prepare
/// its orchestration, start the prepared agent. A daemon advertising three of
/// them can get a user as far as a launch that then fails, which is worse than
/// saying so first.
///
/// The prepare verb is listed by its current spelling, but it is checked
/// through `DaemonCapabilities::supports_prepare_orchestration`, which also
/// accepts the legacy `prepare-workflow` a daemon built before #1045 advertises.
/// No capability string reaches the sentence [`project_actions_reason`]
/// composes, so no user is shown either spelling.
const DESKTOP_PROJECT_CAPABILITIES: [&str; 4] = [
    dot_agent_deck::daemon_protocol::CAP_LIST_PROJECTS,
    dot_agent_deck::daemon_protocol::CAP_RESOLVE_PROJECT,
    dot_agent_deck::daemon_protocol::CAP_PREPARE_ORCHESTRATION,
    dot_agent_deck::daemon_protocol::CAP_START_PREPARED_AGENT,
];

/// Why the project-aware surfaces are unavailable against this daemon, or
/// `None` when every verb they need was advertised (PRD #741 M8).
///
/// **This is the mechanism the build stamp is being demoted in favour of, and it
/// answers a different question.** A stamp asks "are we the same build"; this
/// asks "does this daemon do the thing I am about to ask it to do" — which is
/// the only one of the two a user can act on. It reads the `Hello` reply's
/// advertised set through [`dot_agent_deck::daemon_client::DaemonCapabilities`], the same capture
/// `establish()` hands the client, so the UI's verdict and the client's refusal
/// cannot disagree about the same daemon.
///
/// Absence is a withhold, not a grant: a daemon that advertises no set at all is
/// an older daemon, and [`dot_agent_deck::daemon_client::DaemonCapabilities::supports`] answers `false` for
/// every verb — which is what makes an old deck degrade to "you can watch the
/// agents that are running" instead of offering a launch that will fail.
///
/// The sentence is the DEGRADATION, so it says what still works. A deck whose
/// project verbs are missing is not a broken deck.
fn project_actions_reason(response: &AttachResponse) -> Option<String> {
    let capabilities = dot_agent_deck::daemon_client::DaemonCapabilities::from_hello(response);
    // PRD #2662 M9a: a deck in a cluster withholds these on purpose; its
    // agents start from a repository.
    if capabilities.supports(dot_agent_deck::daemon_protocol::CAP_CLUSTER_DECK)
        && !capabilities.supports(dot_agent_deck::daemon_protocol::CAP_LIST_PROJECTS)
    {
        return Some(CLUSTER_PROJECTS_REASON.to_string());
    }
    let all_advertised = DESKTOP_PROJECT_CAPABILITIES.into_iter().all(|capability| {
        if capability == dot_agent_deck::daemon_protocol::CAP_PREPARE_ORCHESTRATION {
            capabilities.supports_prepare_orchestration()
        } else {
            capabilities.supports(capability)
        }
    });
    if all_advertised {
        return None;
    }
    // The capability strings stay out of the sentence (issue #1045): a user is
    // told what they cannot do and what still works, not which wire verbs are
    // missing, which also keeps the legacy `prepare-workflow` off screen.
    Some(
        "This daemon cannot offer projects or activate orchestrations from here. Agents already running on it stay visible and usable."
            .to_string(),
    )
}

/// PRD #2662 M9a: what a deck in a cluster says in place of its projects.
const CLUSTER_PROJECTS_REASON: &str = "This deck runs its agents in its cluster, where one agent or a team starts from a repository with New agent, so it offers no projects from its folders. Agents already running on it stay visible and usable.";

/// Why the desktop's New agent flow cannot start anything on this deck, or
/// `None` when the deck advertises [`CAP_LIST_DIRECTORIES`] (PRD #1223).
///
/// The flow's directory step browses the deck's own filesystem, and since the
/// typed-path field was removed that is the ONLY way to choose where an agent
/// starts. A deck without the verb therefore has no directory step at all, so
/// the deck step shows it disabled with this sentence rather than letting the
/// user choose it into a dead end. Read from the same `Hello` capture as
/// [`project_actions_reason`], for the same reason.
///
/// [`CAP_LIST_DIRECTORIES`]: dot_agent_deck::daemon_protocol::CAP_LIST_DIRECTORIES
fn new_agent_reason(response: &AttachResponse) -> Option<String> {
    let capabilities = dot_agent_deck::daemon_client::DaemonCapabilities::from_hello(response);
    // PRD #2662 M9a: a deck in a cluster lists no folders, and New agent
    // starts its agents from a repository instead.
    if capabilities.supports(dot_agent_deck::daemon_protocol::CAP_LIST_DIRECTORIES)
        || capabilities.supports(dot_agent_deck::daemon_protocol::CAP_CLUSTER_DECK)
    {
        return None;
    }
    // The capability string stays out of the sentence, as it does in
    // `project_actions_reason` (CLAUDE.md rule 21): the user is told what they
    // cannot do here and what to do instead, not which verb is missing.
    Some(
        "This daemon is too old to let this app browse its folders, so new agents cannot be started on it from here. Start them from a terminal on its machine, or update the daemon."
            .to_string(),
    )
}

/// Whether this deck advertises [`CAP_LIST_DIRECTORIES_OPTIONS`] (issue #1240),
/// so the New agent flow's directory browser may offer its Show hidden control,
/// list symlinked directories and send its filter to the deck. Read from the
/// same `Hello` capture as [`new_agent_reason`]. `false` only narrows the
/// browser to the PRD #1223 listing; the crate's client withholds the options
/// from such a deck anyway, so this decides what the dialog OFFERS, not what
/// is safe to send.
///
/// [`CAP_LIST_DIRECTORIES_OPTIONS`]: dot_agent_deck::daemon_protocol::CAP_LIST_DIRECTORIES_OPTIONS
fn listing_options(response: &AttachResponse) -> bool {
    dot_agent_deck::daemon_client::DaemonCapabilities::from_hello(response)
        .supports(dot_agent_deck::daemon_protocol::CAP_LIST_DIRECTORIES_OPTIONS)
}

/// Why **Stop daemon** cannot act on `endpoint`, or `None` when it can (issue
/// #1073). `wire_stop` is whether the deck's `Hello` advertised
/// `AttachRequest::StopDaemon`.
///
/// The local deck is always offered the stop: `stop_daemon_action` falls back
/// to `run_daemon_stop`, whose pid stop reaches a daemon older than the verb.
/// A remote deck has only the
/// wire verb — the pid stop over a forwarded socket would signal the local
/// `ssh` client (PRD #741 M2) — so one that predates it cannot be stopped from
/// here. The sentence says what to do instead and leaves the verb's name out,
/// as [`new_agent_reason`] does (CLAUDE.md rule 21).
pub(crate) fn stop_daemon_reason(endpoint: &Endpoint, wire_stop: bool) -> Option<String> {
    if wire_stop || endpoint.as_local().is_some() {
        return None;
    }
    Some(
        "This daemon is too old to be stopped from this app. Stop it from a terminal on its machine with `dot-agent-deck daemon stop`, or upgrade it."
            .to_string(),
    )
}

/// Whether the build-stamp comparison is being relaxed, and by what.
///
/// The handshake refuses a daemon whose git-describe stamp differs from the
/// desktop's, which is right by default: two builds can share a wire format and
/// still disagree about what a field means, and the desktop may not recycle a
/// daemon that owns live agents. But the refusal on its own left the user with
/// nowhere to go — a released daemon never matches a branch build, an installed
/// CLI and a downloaded `.app` update on different cadences, and **Replace
/// daemon** is deliberately disabled while agents are live (issue #801).
///
/// Relaxing it ONLY relaxes the stamp comparison. The `PROTOCOL_VERSION` check
/// runs first and is never bypassed, so an actually-incompatible wire is still
/// refused; and the mismatch stays visible in the connection message rather
/// than being swallowed, for whichever of the two switches turned it on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BuildMismatchAllowance {
    /// The stamp check applies: a difference refuses the connection.
    Refuse,
    /// Relaxed for the whole process by [`BUILD_MISMATCH_BYPASS_ENV`].
    Env,
    /// Relaxed for this app session by an explicit in-app confirmation.
    Session,
}

impl BuildMismatchAllowance {
    fn allows(self) -> bool {
        !matches!(self, Self::Refuse)
    }
}

/// Env var arming [`BuildMismatchAllowance::Env`].
const BUILD_MISMATCH_BYPASS_ENV: &str = "DOT_AGENT_DECK_DESKTOP_ALLOW_BUILD_MISMATCH";

/// The in-app allowance, armed by `DesktopAction::AllowBuildMismatch`.
///
/// Deliberately a process-global rather than anything in `DesktopState`: it is
/// SESSION-scoped, so it lives exactly as long as the app process and is never
/// written anywhere. Quitting the app re-arms the refusal, and the user
/// re-affirms the next time they meet the same daemon.
static SESSION_BUILD_MISMATCH_ALLOWED: AtomicBool = AtomicBool::new(false);

/// Arms [`BuildMismatchAllowance::Session`] for the rest of this app session.
pub(crate) fn allow_build_mismatch_this_session() {
    set_session_build_mismatch_allowance(true);
}

fn set_session_build_mismatch_allowance(allowed: bool) {
    SESSION_BUILD_MISMATCH_ALLOWED.store(allowed, Ordering::Relaxed);
}

/// Only `1` and `true` arm the env switch — see the test below.
fn env_allows_build_mismatch() -> bool {
    matches!(
        std::env::var(BUILD_MISMATCH_BYPASS_ENV).as_deref(),
        Ok("1") | Ok("true")
    )
}

/// The two switches are independent and either one is enough. The env var is
/// read first only so that its long-standing wording is what a developer who
/// set it sees; the in-app allowance is unreachable while it is set, because
/// the app never refuses and so never offers the button.
fn build_mismatch_allowance() -> BuildMismatchAllowance {
    if env_allows_build_mismatch() {
        BuildMismatchAllowance::Env
    } else if SESSION_BUILD_MISMATCH_ALLOWED.load(Ordering::Relaxed) {
        BuildMismatchAllowance::Session
    } else {
        BuildMismatchAllowance::Refuse
    }
}

/// A daemon reply that THIS build is guaranteed to classify as incompatible,
/// whatever this build happens to be stamped with.
///
/// # Why this is derived rather than a literal
///
/// A test driving the live handshake — [`hello`], and everything above it —
/// supplies only the *daemon* half of the comparison; the client half is this
/// build's own compiled-in [`dot_agent_deck::daemon_protocol::CONTRACT_BREAKS`].
/// A literal fixture would therefore encode an assumption about what that list
/// happens to hold today, and the previous incarnation of this helper — which
/// derived a *build stamp* — is the cautionary case: its literal predecessors
/// (`0.1.0-gdeadbee`) refused locally and, on a CI checkout with no tags, shared
/// the placeholder's release key with the client, so two tests asserting a
/// refusal quietly got `Connected` instead.
///
/// So the fixture is derived from the client's own list by taking a break the
/// client declares away from the daemon, which puts the pair on opposite sides
/// of a declared break by construction — at an empty list and at a long one
/// alike. The `assert!` is part of the point: a fixture that stops reaching the
/// contract branch fails HERE, naming the reason, rather than letting a caller's
/// `assert_eq!` pass for the wrong reason.
#[cfg(test)]
pub(crate) fn hello_from_a_deck_one_declared_break_behind() -> AttachResponse {
    let mut response = AttachResponse::hello(PROTOCOL_VERSION);
    let mut declared: Vec<String> = dot_agent_deck::daemon_protocol::CONTRACT_BREAKS
        .iter()
        .map(|entry| (*entry).to_string())
        .collect();
    // Dropping one is what an older deck looks like. With nothing to drop there
    // is no older deck to describe, so name a break this build does not have and
    // the divergence runs the other way — still a divergence, still the branch
    // under test.
    if declared.pop().is_none() {
        declared.push("0-a-break-this-build-does-not-declare".to_string());
    }
    assert!(
        matches!(
            compare_contract_breaks(Some(&declared)),
            ContractComparison::Diverged { .. }
        ),
        "the fixture must diverge from this build's own declared breaks, or the \
         contract branch is never entered: {declared:?}"
    );
    response.contract_breaks = Some(declared);
    response
}

fn classify_handshake(
    response: &AttachResponse,
    client_build: &str,
    allowance: BuildMismatchAllowance,
) -> HandshakeInfo {
    let server_protocol_version = response.server_version;
    let daemon_build_version = response.build_version.clone();
    let daemon_version = response.daemon_version.clone();
    let running_agent_count = response
        .running_agents
        .as_ref()
        .map(|summary| summary.count);

    // Set ONLY inside the contract branch, which the protocol check guards. A
    // rejected Hello and a protocol mismatch both return before it, so neither
    // can advertise an override that the bypass would refuse to honour anyway.
    let mut build_stamp_mismatch_only = false;
    let mut build_mismatch_was_bypassed = false;
    // Two halves, kept apart (CLAUDE.md rule 21): `error` is the sentence a
    // user reads — which side is older, what that means, what to do — and
    // `detail` is everything a maintainer needs and a user cannot act on, which
    // the screens show behind a Technical details disclosure. Which buttons to
    // press is NOT said here: that depends on the screen showing the sentence,
    // so the webview composes it (`desktop/src/lib/connectionRemedy.ts`).
    let builds = format!(
        "Builds: app {client_build}, daemon {}.",
        daemon_build_version.as_deref().unwrap_or("unreported")
    );
    let refusal: Option<(String, String)> = if !response.ok {
        Some((
            "The daemon turned this app away. Try again in a moment, and restart the daemon if it keeps happening.".into(),
            format!(
                "The daemon's reply: {}. {builds}",
                response
                    .error
                    .as_deref()
                    .unwrap_or("it rejected Hello without a reason")
            ),
        ))
    } else if server_protocol_version != Some(PROTOCOL_VERSION) {
        let older = OlderSide::from_protocol(server_protocol_version);
        Some((
            format!(
                "{}, and the two cannot work together. {}",
                older.who(),
                older.remedy()
            ),
            format!(
                "The app speaks protocol {PROTOCOL_VERSION}; the daemon reports {}. {builds}",
                server_protocol_version
                    .map(|version| format!("protocol {version}"))
                    .unwrap_or_else(|| "no protocol version".into())
            ),
        ))
    } else if let Some(contract) = contract_refusal(response) {
        // Reached only AFTER the protocol check above returned equal, so the
        // wire shape is already agreed and what is left is meaning. Issue #801:
        // the build stamps are reported in the detail but are not what was
        // compared — the comparison is over the two builds' declared contract
        // breaks, which live in the contract's own source and move with it
        // rather than with a tag.
        build_stamp_mismatch_only = true;
        let detail = format!("{} {builds}", contract.detail);
        let who = contract.older.who();
        // Whichever switch is armed, the mismatch is kept in `error` (not
        // dropped) so the caveat stays on screen for the whole session rather
        // than being silently forgotten.
        build_mismatch_was_bypassed = allowance.allows();
        let sentence = match allowance {
            BuildMismatchAllowance::Env => format!(
                "{who}. Connected anyway because {BUILD_MISMATCH_BYPASS_ENV} is set, which is for development only, so some of what this daemon shows may be wrong."
            ),
            BuildMismatchAllowance::Session => format!(
                "{who}. You chose to connect anyway for this session, so some of what this daemon shows may be wrong. {}",
                contract.older.remedy()
            ),
            BuildMismatchAllowance::Refuse => format!(
                "{who}. The app has not connected, because it could misread some of what this daemon reports. {}",
                contract.older.remedy()
            ),
        };
        Some((sentence, detail))
    } else {
        None
    };
    let (error, error_detail) = match refusal {
        Some((sentence, detail)) => (Some(sentence), Some(detail)),
        None => (None, None),
    };

    HandshakeInfo {
        status: if error.is_some() && !build_mismatch_was_bypassed {
            ConnectionStatus::Incompatible
        } else {
            ConnectionStatus::Connected
        },
        error: error.map(safe_message),
        error_detail: error_detail.map(safe_message),
        server_protocol_version,
        daemon_build_version,
        daemon_version,
        running_agent_count,
        build_stamp_mismatch_only,
        hello_refused: !response.ok,
        // PRD #741 M8: read from the SAME reply, so the surface the UI offers
        // and the refusal `DaemonClient` would raise come from one capture.
        // Computed for every classification, including the refused ones —
        // `disconnected_snapshot` carries `None` and the webview reads an absent
        // reason as "nothing to say", which on a screen that is already telling
        // the user the deck is unreachable is the right amount to say.
        project_actions_reason: response
            .ok
            .then(|| project_actions_reason(response))
            .flatten(),
        new_agent_reason: response.ok.then(|| new_agent_reason(response)).flatten(),
        listing_options: response.ok && listing_options(response),
        fleet_view: response.ok
            && dot_agent_deck::daemon_client::DaemonCapabilities::from_hello(response)
                .supports(dot_agent_deck::daemon_protocol::CAP_FLEET_VIEW),
        cluster_deck: response.ok
            && dot_agent_deck::daemon_client::DaemonCapabilities::from_hello(response)
                .supports(dot_agent_deck::daemon_protocol::CAP_CLUSTER_DECK),
        wire_stop: response.ok
            && dot_agent_deck::daemon_client::DaemonCapabilities::from_hello(response)
                .supports(dot_agent_deck::daemon_protocol::CAP_STOP_DAEMON),
        hook_binary_notices: hook_binary_notices(response),
        trust_requests: trust_requests(response),
        agent_permissions: agent_permissions(response),
    }
}

/// PRD #1886 part B: the one-time stop question's state a `Hello` reply
/// carries, for the webview. None from a refused handshake, or from a daemon
/// that does not advertise `agent-permissions` (`agent_permissions_of`
/// decides, and bounds every label again, finding 7).
fn agent_permissions(response: &AttachResponse) -> Option<crate::dto::AgentPermissionsDto> {
    if !response.ok {
        return None;
    }
    dot_agent_deck::daemon_client::agent_permissions_of(response)
        .map(|state| crate::dto::AgentPermissionsDto::new(&state))
}

/// Issue #2330: the pending approval requests a `Hello` reply carries, for the
/// webview. None from a refused handshake, or from a daemon that does not
/// advertise `trust-requests` (`trust_requests_of` decides, and bounds and
/// escapes the list).
fn trust_requests(response: &AttachResponse) -> Vec<crate::dto::TrustRequestDto> {
    if !response.ok {
        return Vec::new();
    }
    dot_agent_deck::daemon_client::trust_requests_of(response)
        .map(|list| {
            list.requests
                .iter()
                .filter_map(crate::dto::TrustRequestDto::new)
                .collect()
        })
        .unwrap_or_default()
}

/// Issue #1637: the notices a `Hello` reply carries, for the webview. None from
/// a refused handshake or a daemon that predates them.
fn hook_binary_notices(response: &AttachResponse) -> Vec<crate::dto::HookBinaryNoticeDto> {
    if !response.ok {
        return Vec::new();
    }
    response
        .hook_binary_notices
        .iter()
        .flatten()
        .map(crate::dto::HookBinaryNoticeDto::new)
        .collect()
}

/// The held client's admission ([`DaemonClient::with_protocol_gate_admitting`]):
/// the `Hello` that opens a gated request's own connection, classified exactly
/// as the connect-time handshake is — protocol, declared contract breaks, and
/// whichever allowance is armed at the moment of the request. Refused in the
/// classification's own sentence, so a request refused here reads the same as
/// the deck's connection banner.
fn admits_on_its_own_connection(response: &AttachResponse) -> Result<(), String> {
    let info = classify_handshake(
        response,
        &dot_agent_deck::build_id::local_build_id(),
        build_mismatch_allowance(),
    );
    match info.status {
        ConnectionStatus::Connected => Ok(()),
        _ => Err(info
            .error
            .unwrap_or_else(|| "the daemon is not compatible with this app".into())),
    }
}

/// [`classify_handshake`] with the process-wide allowance read, for
/// `endpoint_test`'s pure classification tests.
///
/// Test-only and deliberately narrow: `Test connection` must classify a
/// handshake exactly as the connection banner does, so it reuses this
/// classifier rather than growing a second one — and the tests that pin the
/// split it adds have to drive the same function the production path does.
#[cfg(test)]
pub(crate) fn classify_handshake_for_test(
    response: &AttachResponse,
    client_build: &str,
) -> HandshakeInfo {
    classify_handshake(response, client_build, build_mismatch_allowance())
}

/// The classified handshake as a [`DesktopConnection`], stamped with the deck it
/// was taken against.
///
/// **PRD #742 M3 added the endpoint, and that one parameter is the whole of
/// test-plan items 8 and 9.** `snapshot_with` has taken the deck as an argument
/// since #741 M4(a) and this function dropped it at the one place the identity
/// is written, reading `socket_path_text()` and `selection_fields()` off the
/// process-global selection instead. So every deck in a fleet was emitted under
/// the *selected* deck's name — and since the frontend derives `daemonId` from
/// `connection.socketPath` and keys agents by `(daemonId, agentId)`, two decks
/// arriving under one identity do not render an error, they render one fleet
/// where there were two.
fn connection_from_handshake(endpoint: &Endpoint, handshake: HandshakeInfo) -> DesktopConnection {
    let (deck_kind, local_only_reason, selection_fallback) = selection_fields(endpoint);
    DesktopConnection {
        status: handshake.status,
        socket_path: deck_path_text(endpoint),
        // PRD #742 M5: the KEY beside the label, from the same endpoint and in
        // the same breath — the two disagreeing is the whole defect, and the
        // only way to make them disagree now is to hand this function the wrong
        // deck, which is the mistake M3 already closed.
        deck_id: deck_wire_id(endpoint),
        deck_kind,
        local_only_reason,
        stop_daemon_reason: stop_daemon_reason(endpoint, handshake.wire_stop),
        selection_fallback,
        error: handshake.error,
        error_detail: handshake.error_detail,
        client_protocol_version: PROTOCOL_VERSION,
        server_protocol_version: handshake.server_protocol_version,
        client_build_version: dot_agent_deck::build_id::local_build_id(),
        daemon_build_version: handshake.daemon_build_version,
        running_agent_count: handshake.running_agent_count,
        build_stamp_mismatch_only: handshake.build_stamp_mismatch_only,
        project_actions_reason: handshake.project_actions_reason,
        new_agent_reason: handshake.new_agent_reason,
        listing_options: handshake.listing_options,
        fleet_view: handshake.fleet_view,
        cluster_deck: handshake.cluster_deck,
        cluster_entry: matches!(endpoint, Endpoint::Cluster(_)),
        // PRD #1487 D8: computed here, from the version the daemon reported,
        // so no client compares versions on its own.
        upgrade_offer: dot_agent_deck::daemon_upgrade::upgrade_offer(
            handshake.daemon_version.as_deref(),
        ),
        daemon_version: handshake.daemon_version,
        // A daemon answered the handshake, so this is no disconnected deck.
        disconnected_reason: None,
        hook_binary_notices: handshake.hook_binary_notices,
        trust_requests: handshake.trust_requests,
        agent_permissions: handshake.agent_permissions,
        // A handshake lists nothing; `connected_snapshot` names the process
        // whose listing the snapshot carries.
        incarnation: dot_agent_deck::daemon_client::Incarnation::default(),
        process: None,
    }
}

/// One handshake exchange, classified — and the reply it was classified from.
///
/// The reply is carried out rather than dropped because it is also where the
/// daemon advertises its capability set (PRD #819 M5), and `trusted_daemon()`
/// is exactly the site
/// [`DaemonClient::store_capabilities_from_hello`] was written for: capturing
/// the set here costs nothing, while letting `DaemonClient::capabilities()`
/// learn it on its own would spend a second `Hello` on a connection whose
/// handshake reply is already in hand.
pub(crate) async fn hello(socket_path: &Path) -> Result<(HandshakeInfo, AttachResponse), String> {
    bounded_reply("the handshake", hello_exchange(socket_path)).await
}

/// How long the desktop waits for ONE daemon reply before calling the deck not
/// answering (PRD #742 M14).
///
/// # Why a bound exists at all
///
/// Every request this crate sends is a `connect`, a write and a `read_response`,
/// and `read_response` waits for as long as the peer keeps the socket open. A
/// daemon that ACCEPTS a connection and never answers it is therefore not a
/// failure any caller can observe — it is a future that never completes. That is
/// a different thing from a deck being down, which is an immediate `ECONNREFUSED`
/// and has always worked.
///
/// It costs more than a stuck request. A deck's watcher emits its first snapshot
/// only *after* its first reply — a handshake, a subscription and a `ListAgents`
/// — so a peer that stalls any of the three leaves the webview with a deck it
/// has been told exists and has heard nothing about, forever. M14 renders that
/// as a pending group, which is right for the seconds an ssh tunnel takes and
/// wrong as a permanent state: a spinner that never resolves is worse than a
/// late appearance.
///
/// # What this bounds, and what it does not
///
/// The three replies above are the ones a first snapshot waits on, and each is
/// bounded here; the `ssh` forward before them already was, at
/// `FORWARD_READY_TIMEOUT`. What stays outside any clock is the watcher TASK
/// itself ending — a panic inside its loop — which leaves the deck with nothing
/// to emit for it at all. That is bounded by a user action rather than by time:
/// `WatcherClaim::watching` is what makes the webview's Reconnect start a
/// replacement, where before M14 the dead claim refused one for the life of the
/// process.
///
/// # Why fifteen seconds
///
/// A responsive daemon answers any of the three in sub-milliseconds — the reply
/// is built from an in-memory registry — so this is three to four orders of
/// magnitude of headroom rather than a tuned value, and nothing legitimate is
/// near it. It sits deliberately below the 30s
/// [`dot_agent_deck::remote_tunnel`] forward-ready timeout that precedes it, so
/// the two bounds add to something a user will wait through rather than
/// multiply; and above the watcher's 5s reconcile interval, so a deck that is
/// merely quiet is never mistaken for one that is stalled.
///
/// **Not applied to the event stream**, which is long-lived by design: this
/// bounds the RESP that confirms a subscription, and never the frames after it.
pub(crate) const DECK_REPLY_TIMEOUT: Duration = Duration::from_secs(15);

/// Bound one daemon round trip at [`DECK_REPLY_TIMEOUT`].
///
/// The elapsed case is reported as what it is — a deck that took the connection
/// and did not answer — rather than folded into the transport error beside it,
/// because the two send a reader to different places: one says the deck is not
/// there and the other says it is there and wedged.
pub(crate) async fn bounded_reply<T, E: std::fmt::Display>(
    what: &str,
    reply: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T, String> {
    bounded_reply_within(what, DECK_REPLY_TIMEOUT, reply).await
}

/// [`bounded_reply`] at `timeout`, for a verb the daemon itself bounds at
/// longer than [`DECK_REPLY_TIMEOUT`] (PRD #1790 stage 2: a list with its Git
/// facts, a reclaim's checks and removal).
pub(crate) async fn bounded_reply_within<T, E: std::fmt::Display>(
    what: &str,
    timeout: Duration,
    reply: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T, String> {
    match tokio::time::timeout(timeout, reply).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(safe_message(error.to_string())),
        Err(_) => Err(safe_message(format!(
            "the daemon took the connection but did not answer {what} within {}s",
            timeout.as_secs()
        ))),
    }
}

async fn hello_exchange(socket_path: &Path) -> Result<(HandshakeInfo, AttachResponse), String> {
    let client_build = dot_agent_deck::build_id::local_build_id();
    let stream = IpcStream::connect(socket_path)
        .await
        .map_err(|error| safe_message(error.to_string()))?;
    let (mut reader, mut writer) = stream.into_split();
    let response = issue_command(
        &mut reader,
        &mut writer,
        &AttachRequest::Hello {
            client_version: PROTOCOL_VERSION,
            client_build_version: Some(client_build.clone()),
            follow_on: false,
        },
    )
    .await
    .map_err(|error| safe_message(error.to_string()))?;
    let info = classify_handshake(&response, &client_build, build_mismatch_allowance());
    Ok((info, response))
}

/// PRD #1105 M11 step 4 — this desktop process's client identity on every deck.
///
/// Generated **once per process** and handed to every link [`establish`] builds,
/// so every terminal attach — on any deck, and across the link re-establishment
/// that happens every [`HANDSHAKE_REVALIDATE_INTERVAL`] — names the same client,
/// and so does every focus claim. Per process rather than per link or per deck
/// because focus belongs to what a person is looking at, which is this app, and
/// each daemon only ever sees its own attaches. A restarted app is a new client,
/// which is why this is random rather than derived from anything durable.
pub(crate) fn desktop_client_id() -> &'static str {
    static CLIENT_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    CLIENT_ID.get_or_init(dot_agent_deck::daemon_client::generate_client_id)
}

/// Take one handshake against `endpoint` and build the link behind it.
///
/// PRD #741 M4(a): this is the **establishment** path, reached once per
/// endpoint per [`HANDSHAKE_REVALIDATE_INTERVAL`] rather than once per request
/// batch. Everything in it is per-connection work that was being paid
/// per-refresh — including the blocking `std::fs::metadata` in the trust check,
/// which is the "incidental win" PRD #741's `#745` answer names.
async fn establish(
    endpoint: &Endpoint,
    tunnels: &EndpointTunnels,
) -> Result<TrustedDaemon, String> {
    // PRD #741 M2: the trust check stays exactly where it was — out of band and
    // BEFORE the first connect, on the inode itself. It is LOCAL-only, and that
    // is a statement about what it can prove rather than an omission: uid +
    // 0o600 on an inode says nothing about a daemon on another machine, whose
    // trust rests on ssh host-key and user authentication instead (M5). Moving
    // it inside connect would change the Unix semantics it exists for.
    //
    // M4(a) moves it off the per-refresh path by moving the whole of this
    // function there — it is still the first thing that happens, and still
    // happens before anything connects, which is the property M2 pinned. What
    // changed is only how often: once per establishment rather than once per
    // `get_snapshot()`.
    if let Some(local) = endpoint.as_local() {
        dot_agent_deck::platform::fsperm::verify_endpoint_trusted(local.path()).map_err(
            |reason| {
                safe_message(format!(
                    "refusing to connect to the daemon at {}: {reason}",
                    local.path().to_string_lossy()
                ))
            },
        )?;
    }
    // PRD #741 M7: the address comes from a LEASE on the transport, not from
    // the endpoint. `Endpoint::connect_address` errors for the `Remote` arm by
    // design — an endpoint alone has no address until a tunnel exists — so this
    // is the line that makes a remote deck reachable at all, and the lease is
    // held on the link below so the tunnel cannot be closed under it.
    let transport = tunnels
        .acquire(endpoint)
        .await
        .map_err(|error| safe_message(error.to_string()))?;
    // PRD #741 M3: `hello()` still takes the raw address and still connects with
    // an `IpcStream`, deliberately. Under DECISION 1A a remote deck is reached
    // through a forwarded Unix socket, so the handshake needs no transport of
    // its own — M5 supplies the address, not a different way of opening it.
    let (info, response) = hello(transport.address()).await?;
    let connection = connection_from_handshake(endpoint, info);
    // Built from the TRANSPORT rather than the address, so the client carries
    // what a `stat` of that address is allowed to mean. `DaemonClient::new`
    // would stamp a tunnel's own socket `LocalInode` and put `exists()`-as-health
    // back on exactly the inode M3's `Elsewhere` protects.
    //
    // PRD #1105 M11: and under this process's one client identity, so every
    // attach made through the link names the desktop. No capability check is
    // needed for that: an older daemon's `AttachRequest` does not deny unknown
    // fields, so it decodes the attach and ignores `client_id`.
    //
    // PRD #1666 part 2: and gated, with this module's own classification as the
    // admission. Every attach, agent listing, start and subscription this link
    // carries — the watcher's, the snapshot's, New agent's, an orchestration
    // launch's — goes on a connection whose own `Hello` the daemon
    // answered and `classify_handshake` accepted, so a daemon that replaced
    // this one after the reply above is refused on that request exactly as it
    // would be at connect, contract breaks and `Connect anyway` included.
    let client = transport
        .client()
        .map_err(safe_message)?
        .with_client_id(desktop_client_id())
        .with_protocol_gate_admitting(admits_on_its_own_connection);
    // PRD #819 M5/M6: capture the advertised set from THIS reply.
    //
    // Its invalidation rule used to be satisfied structurally by accident —
    // every `trusted_daemon()` built a fresh client, so the capture could not
    // outlive the connection it described because the client did not either.
    // PRD #741 M4(a) holds the client, so the rule is now satisfied
    // deliberately instead: the capture and the handshake it came from are the
    // same object, and [`DaemonLinks::invalidate`] drops both together. There
    // is no path that replaces one without the other.
    client.store_capabilities_from_hello(&response);
    Ok(TrustedDaemon {
        client: Arc::new(client),
        connection,
        _transport: transport,
        established: Instant::now(),
    })
}

/// The link for the selected deck, establishing one if needed.
///
/// PRD #741 M4(a): takes the store because the link is HELD in `DesktopState`
/// rather than rebuilt here. The endpoint is still
/// [`selected_endpoint`]'s — M9 is what makes that a user choice — so this
/// remains the one function every desktop call site goes through.
/// **For an operation whose only later step is the daemon reply.** It reads the
/// applied selection at the instant it runs, so an operation that still needs
/// to know which deck it was talking to *after* the await — to clean up, to
/// publish, to pick a second address — must capture a
/// [`crate::dto::DeckScope`] instead and hand its endpoint to
/// [`DaemonLinks::trusted`] directly. `DesktopAction::StopAgent` is the site
/// that proved the distinction matters; see `crate::stop_agent_action`.
///
/// **Refused under All Decks** (#1083), before any deck is contacted. Every
/// caller acts on one deck — the project listing and resolve, the Runs
/// screen's workflow launch, rename, submitted text — and All Decks resolves
/// the selection to the local deck only because the plumbing needs an
/// endpoint. Taking that as the target would launch on this machine's deck
/// because the user chose every deck; see [`crate::dto::DeckScope::one_selected`].
pub(crate) async fn trusted_daemon(links: &DaemonLinks) -> Result<Arc<TrustedDaemon>, String> {
    let scope = crate::dto::DeckScope::one_selected()?;
    links.trusted(scope.endpoint()).await
}

/// The selected deck's snapshot. Same caveat as [`trusted_daemon`]: this is a
/// read of the selection, not a statement about an operation's deck.
pub(crate) async fn get_snapshot(links: &DaemonLinks) -> DesktopSnapshot {
    snapshot_of(crate::dto::DeckScope::selected().endpoint(), links).await
}

/// Connect anyway (issue #801), answered for the deck the user pressed it on
/// (issue #1472).
///
/// Arms the session allowance and handshakes `endpoint` again. The snapshot it
/// returns is what that deck now looks like, so the caller reports what
/// actually happened instead of assuming the connection came up: before #1472
/// the action handed back the SELECTED deck's snapshot, which said nothing
/// about a refused deck the overview had offered the button on.
///
/// The `invalidate_all` is carried over from #801's handler unchanged. It is
/// not what lets the deck connect — a refusal is never held (see
/// [`DaemonLinks::trusted`]), so the next handshake reads the allowance anyway —
/// and the tests here pass without it; it re-classifies every deck under the
/// new allowance at once rather than leaving that to each link's revalidation.
pub(crate) async fn connect_anyway(links: &DaemonLinks, endpoint: &Endpoint) -> DesktopSnapshot {
    allow_build_mismatch_this_session();
    links.invalidate_all().await;
    snapshot_of(endpoint, links).await
}

/// Why [`connect_anyway`] did not leave the deck connected, in the words the
/// user reads, or `None` when it did.
///
/// The deck's own connection message still says what the daemon reported; this
/// is the sentence for the button the user just pressed, so it says what went
/// wrong and what to do rather than repeating the handshake.
pub(crate) fn connect_anyway_failure(connection: &DesktopConnection) -> Option<String> {
    // No sentence sends the user to Reconnect, because it is not needed:
    // what retries this deck is its own watcher, every
    // `WATCH_RETRY_DELAY`, under the allowance just armed — so a deck that
    // starts answering connects without another click, and the sentence says
    // so. A `Disconnected` here is either the handshake or the agent-list
    // request failing; the deck's card shows which, from the snapshot's error.
    match connection.status {
        ConnectionStatus::Connected => None,
        ConnectionStatus::Disconnected => Some(
            "Could not connect to this daemon: it did not respond as expected, and its card shows what went wrong. The app keeps trying and connects to it as soon as it responds."
                .into(),
        ),
        ConnectionStatus::Incompatible if !connection.build_stamp_mismatch_only => Some(
            "Could not connect to this daemon: it now runs a build this app cannot talk to at all, which Connect anyway cannot get past. Run a daemon from the same release as the app."
                .into(),
        ),
        ConnectionStatus::Incompatible => Some(
            "Could not connect to this daemon, and its card shows what it reported. Run a daemon from the same release as the app."
                .into(),
        ),
    }
}

/// [`get_snapshot`] against a named deck rather than the selected one.
///
/// Split out at M4(a) so the snapshot path can be driven against a scripted
/// socket without reaching for the process-global
/// `DOT_AGENT_DECK_ATTACH_SOCKET`, and because PRD #741 M9 makes the selection a
/// parameter in earnest.
pub(crate) async fn snapshot_of(endpoint: &Endpoint, links: &DaemonLinks) -> DesktopSnapshot {
    snapshot_with(endpoint, links, None).await
}

/// [`get_snapshot`] answered from the watcher's incremental view where it can be
/// (PRD #741 M4(b)).
///
/// The split is deliberately narrow: **only the watcher passes a view**, so
/// every other caller — `desktop_get_snapshot`, `bootstrap`, and the
/// `refresh_and_emit` that tails every `DesktopAction` — still fetches the whole
/// list exactly as it did at M4(a). Those are user-initiated and rare, they
/// follow acts that just changed the registry, and making them cached would have
/// traded the milestone's own no-user-visible-change rule for a saving of
/// nothing.
///
/// The view decides; this function only obeys. When it asks for a fetch the
/// reply is installed into it and rendered from it, so the fetch path and the
/// cached path render through the same code and cannot disagree about the
/// mapping.
pub(crate) async fn snapshot_with(
    endpoint: &Endpoint,
    links: &DaemonLinks,
    mut view: Option<&mut AgentView>,
) -> DesktopSnapshot {
    // Issue #1637: the daemon's hook-binary notices changed, and they live on
    // the `Hello` reply the held link captured. Drop it so this refresh
    // handshakes again.
    if view
        .as_deref_mut()
        .is_some_and(AgentView::take_handshake_due)
    {
        links.invalidate(endpoint).await;
    }
    let daemon = match links.trusted(endpoint).await {
        Ok(daemon) => daemon,
        Err(error) => return disconnected_with_reason(endpoint, links, error).await,
    };
    let connection = daemon.connection();
    if connection.status != ConnectionStatus::Connected {
        // Unchanged, and deliberately never cached: on this path
        // `running_agent_count` comes from the handshake and gates the
        // **Replace daemon** button. M4(a) kept it off the held-link path for
        // that reason and M4(b) keeps it off the held-*list* path for the same
        // one.
        return DesktopSnapshot {
            connection,
            agents: Vec::new(),
            // Issue #887: no `ListAgents` was issued on this path, so no
            // revision was reported. Same rule as `running_agent_count` above.
            schedule_revision: None,
            protocol_version: PROTOCOL_VERSION,
            source: "daemon",
            fleet: observed_fleet(),
            unconfigured: unconfigured_fleet(),
            observed: observed_fleet_decks(),
            all_decks: crate::dto::all_decks_applied(),
            host_metrics: None,
            ended_roles: Vec::new(),
            snapshot_seq: crate::dto::next_snapshot_seq(),
        };
    }

    if let Some(view) = view {
        if view.needs_fetch(tokio::time::Instant::now()).is_none() {
            let records = view.records();
            let host = held_host_metrics(view);
            // The watcher's view is kept current by the stream, so it is read
            // now.
            let snapshot = connected_snapshot(
                connection,
                records,
                view.schedule_revision(),
                host,
                (view.incarnation().cloned(), view.process().cloned()),
                view.ended_roles().to_vec(),
                crate::dto::next_snapshot_seq(),
            );
            return mark_instances(snapshot, view.on_demand_instance_agents());
        }
        // PRD #1258 M4: the host sample rides the same refreshes the list does —
        // the first one, every reconcile tick and every refetch — and is asked
        // concurrently, so the two waits overlap rather than add up: the refresh
        // waits for the slower of the two replies. The host request is bounded
        // at `HOST_METRICS_REPLY_TIMEOUT` (2 s), so it can lengthen a refresh by
        // at most that much, and only when the deck's sample is slower than its
        // agent list.
        let ((listing, seq), host) = tokio::join!(
            listed_with_seq(&daemon.client),
            fetch_host_metrics(&daemon.client),
        );
        return match listing {
            Ok(listing) => {
                let now = tokio::time::Instant::now();
                view.install(listing, now);
                view.install_host_metrics(host, now);
                let host = held_host_metrics(view);
                let snapshot = connected_snapshot(
                    connection,
                    view.records(),
                    view.schedule_revision(),
                    host,
                    (view.incarnation().cloned(), view.process().cloned()),
                    view.ended_roles().to_vec(),
                    seq,
                );
                mark_instances(snapshot, view.on_demand_instance_agents())
            }
            Err(error) => {
                // The fetch failed, so the view's demand stands: it was never
                // cleared, and the next refresh will try again rather than
                // promoting whatever it was holding into an answer.
                links.invalidate(endpoint).await;
                disconnected_with_reason(endpoint, links, error).await
            }
        };
    }

    // PRD #742 M14: bounded, like the handshake above it. This is the call that
    // produces a deck's FIRST snapshot, so a peer that stalls here is a deck the
    // webview never hears from rather than a request that is merely slow.
    let ((listing, seq), host) = tokio::join!(
        listed_with_seq(&daemon.client),
        fetch_host_metrics(&daemon.client),
    );
    match listing {
        Ok(listing) => {
            let snapshot = connected_snapshot(
                connection,
                listing.records,
                listing.schedule_revision,
                host.map(|report| HostMetricsReportDto::from_report(&report, Duration::ZERO)),
                (listing.incarnation, listing.process),
                listing.ended_roles,
                seq,
            );
            mark_instances(snapshot, &listing.on_demand_instance_agents)
        }
        Err(error) => {
            // The held link just failed to carry a request. Whatever is at the
            // other end is not the daemon this handshake classified, so the
            // classification goes with the connection — the next call
            // handshakes again rather than reporting a verdict it can no longer
            // support.
            links.invalidate(endpoint).await;
            disconnected_with_reason(endpoint, links, error).await
        }
    }
}

/// PRD #1790 PR C (journal/restore/213, 214): the deck's agent list, with the
/// [`crate::dto::next_snapshot_seq`] drawn the moment its reply arrived —
/// before the host-metrics answer it is joined with, which can take longer.
async fn listed_with_seq(
    client: &DaemonClient,
) -> (
    Result<dot_agent_deck::daemon_client::AgentListing, String>,
    u64,
) {
    let listing = bounded_reply("ListAgents", client.list_agents_detailed()).await;
    (listing, crate::dto::next_snapshot_seq())
}

/// The disconnected snapshot for `endpoint`, carrying why it is not connected
/// and the control that earns (issue #1490).
pub(crate) async fn disconnected_with_reason(
    endpoint: &Endpoint,
    links: &DaemonLinks,
    error: impl AsRef<str>,
) -> DesktopSnapshot {
    let reason = links.disconnected_reason(endpoint).await;
    disconnected_snapshot_because(endpoint, error, &reason)
}

/// The connected snapshot for a set of agent records.
///
/// PRD #741 M4(a): the count comes from THESE RECORDS rather than from the held
/// handshake, and it is the same number from the same source — the daemon
/// answers `Hello`'s `running_agents` with
/// `RunningAgentsSummary::from_records(&registry.agent_records())` and answers
/// `ListAgents` with `registry.agent_records()`, so the count is `records.len()`
/// either way. Reading it here rather than off the handshake is what keeps the
/// one user-visible number the handshake carries at least as fresh as it was
/// before the link was held — it feeds the "the daemon reports N live agents"
/// line in the Stop-daemon confirmation.
///
/// **M4(b) makes `records` sometimes the cached list rather than a fresh reply,
/// and the count stays derived from it on purpose.** The alternative — a fresh
/// count beside a cached list — would let the banner and the tiles disagree,
/// which is a worse failure than both being up to
/// [`crate::agent_view::RECONCILE_INTERVAL`] old together. The number is
/// advisory in any case: the refusal that actually protects a live orchestration
/// is made daemon-side by `run_daemon_stop` (issue #770), not by this figure,
/// and every `DesktopAction` — Stop included — tails a full `refresh_and_emit`.
/// PRD #1258 M4: how long the bridge waits for a host-metrics answer. Short,
/// because the sample is a few `statvfs` calls and two small reads on the
/// daemon's side, and a deck whose filesystem stalls should cost a refresh this
/// much at most rather than [`DECK_REPLY_TIMEOUT`].
const HOST_METRICS_REPLY_TIMEOUT: Duration = Duration::from_secs(2);

/// PRD #1258 M4: ask the deck for its host sample. The capability check is
/// [`DaemonClient::host_metrics`]'s, read from the cache the handshake seeded,
/// so an older daemon costs no connection and answers `NotAvailable`. `None`
/// when the request failed or did not answer in time: a host reading is
/// informational, so a failure here never marks the link stale.
async fn fetch_host_metrics(
    client: &DaemonClient,
) -> Option<dot_agent_deck::daemon_client::HostMetricsReport> {
    match tokio::time::timeout(HOST_METRICS_REPLY_TIMEOUT, client.host_metrics()).await {
        Ok(Ok(report)) => Some(report),
        Ok(Err(_)) | Err(_) => None,
    }
}

/// PRD #1258 M4: the view's held host answer, aged by how long it has been held.
fn held_host_metrics(view: &AgentView) -> Option<HostMetricsReportDto> {
    view.host_metrics().map(|(report, at)| {
        HostMetricsReportDto::from_report(
            report,
            tokio::time::Instant::now().saturating_duration_since(*at),
        )
    })
}

///
/// PRD #1666 part 2 (G-fix4): every row is stamped with `incarnation`, the
/// daemon process whose reply `records` is (PRD #2662 M9a: on a deck whose
/// agent ids outlive its process, the deck's id, with the process beside it), so an action the webview sends
/// back for one of them is bound to that process. `None` — a listing over an
/// unbound, ungated handle, which the held client never is — stamps a daemon
/// that named no process, and an action bound to that is refused outright
/// (PRD #1666 part 2, G-fix5: `ClientError::DaemonUnnamed`).
fn connected_snapshot(
    connection: DesktopConnection,
    records: Vec<dot_agent_deck::daemon_client::AgentRecord>,
    schedule_revision: Option<u64>,
    host_metrics: Option<HostMetricsReportDto>,
    (incarnation, process): (
        Option<dot_agent_deck::daemon_client::Incarnation>,
        Option<dot_agent_deck::daemon_client::Incarnation>,
    ),
    ended_roles: Vec<dot_agent_deck::ended_role::EndedRole>,
    snapshot_seq: u64,
) -> DesktopSnapshot {
    let incarnation = incarnation.unwrap_or_default();
    // PRD #2662 M9a: stated only where it differs, a deck whose agent ids
    // outlive its process; a machine deck's connection is unchanged.
    let process = process.filter(|process| !process.is_unnamed() && *process != incarnation);
    DesktopSnapshot {
        snapshot_seq,
        ended_roles: ended_roles.into_iter().map(Into::into).collect(),
        connection: DesktopConnection {
            running_agent_count: Some(records.len()),
            // G-fix7c: the deck's process, stated even when it lists no agent.
            incarnation: incarnation.clone(),
            process,
            ..connection
        },
        agents: records
            .into_iter()
            .map(|record| DesktopAgent {
                incarnation: incarnation.clone(),
                ..map_agent(record)
            })
            .collect(),
        // Issue #887: carried beside the records it arrived with — including on
        // the cached path, where the view replays the revision from the reply
        // that installed those records. A fresh revision beside a cached list
        // would make the picker re-list against a list it cannot yet see.
        schedule_revision,
        protocol_version: PROTOCOL_VERSION,
        source: "daemon",
        // The applied document's observed set, not this deck's anything — so
        // every deck in a fleet carries the same list and a webview may prune
        // its map on whichever snapshot happens to land first (PRD #742 M5).
        fleet: observed_fleet(),
        unconfigured: unconfigured_fleet(),
        observed: observed_fleet_decks(),
        all_decks: crate::dto::all_decks_applied(),
        host_metrics,
    }
}

/// Issue #929: mark the rows the daemon lists as on-demand instances. It says
/// which beside the records rather than on them, so this follows the mapping.
fn mark_instances(mut snapshot: DesktopSnapshot, instances: &[String]) -> DesktopSnapshot {
    for agent in &mut snapshot.agents {
        if let DesktopTab::Orchestration {
            on_demand_instance, ..
        } = &mut agent.tab
        {
            *on_demand_instance = instances.contains(&agent.id);
        }
    }
    snapshot
}

fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(windows)]
    {
        true
    }
}

fn daemon_binary_name() -> &'static str {
    if cfg!(windows) {
        "dot-agent-deck.exe"
    } else {
        "dot-agent-deck"
    }
}

fn resolve_daemon_executable() -> Result<PathBuf, String> {
    if let Some(raw) = std::env::var_os("DOT_AGENT_DECK_BINARY") {
        let path = PathBuf::from(raw);
        if is_executable_file(&path) {
            return Ok(path);
        }
        return Err(format!(
            "DOT_AGENT_DECK_BINARY is not an executable file: {}",
            path.to_string_lossy()
        ));
    }

    if let Ok(current_exe) = std::env::current_exe()
        && let Some(parent) = current_exe.parent()
    {
        let sibling = parent.join(daemon_binary_name());
        if sibling != current_exe && is_executable_file(&sibling) {
            return Ok(sibling);
        }

        for ancestor in parent.ancestors() {
            let candidate = ancestor.join(daemon_binary_name());
            if candidate != current_exe && is_executable_file(&candidate) {
                return Ok(candidate);
            }
        }
    }

    if let Some(path_env) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&path_env) {
            let candidate = directory.join(daemon_binary_name());
            if is_executable_file(&candidate) {
                return Ok(candidate);
            }
        }
    }

    Err(
        "dot-agent-deck CLI was not found; build/install it, place it next to the desktop binary, or set DOT_AGENT_DECK_BINARY before launching the desktop app"
            .into(),
    )
}

/// Start this app's own daemon build, detached, under `state_dir` — the
/// process half of [`bootstrap`]'s lazy-spawn.
fn spawn_daemon_with_state_dir(state_dir: &Path) -> io::Result<()> {
    let executable = resolve_daemon_executable()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    spawn_daemon_serve_detached_with_exe(state_dir, &executable).map(|_| ())
}

/// PRD #1487 M5: the local Replace daemon's successor — the same build and the
/// same detached spawn [`bootstrap`] starts when nothing is answering. Called
/// by `daemon_upgrade::WireDaemonPort` only once the old daemon has released
/// the endpoint; it verifies the new one answers afterwards.
pub(crate) fn spawn_local_daemon() -> Result<(), String> {
    spawn_daemon_with_state_dir(&dot_agent_deck::config::state_dir())
        .map_err(|error| safe_message(error.to_string()))
}

/// The remote deck a check or a start reaches for `endpoint` (`remote`): it
/// runs the deck-list row's recorded deck binary — a Homebrew install records
/// its own — or the default install path when the row records none, and a
/// Homebrew install found in place of a missing default one is recorded on
/// that row (issue #1675), as `connect` records it. `Err` when the deck list
/// could not be read or holds no row for this deck, kept apart from a row with
/// no binary (PR #1623 review): running the default path on a failed lookup
/// would report a recorded non-default install as "not installed". The binary
/// is validated when the row is read, so it is safe to put in a remote command.
pub(crate) fn remote_deck_for(
    endpoint: &Endpoint,
    remote: &dot_agent_deck::daemon_client::RemoteEndpoint,
) -> Result<
    dot_agent_deck::daemon_start::RemoteDeck<dot_agent_deck::remote::SystemSshExecutor>,
    String,
> {
    remote_deck_in(endpoint, remote, crate::decks::remotes_path())
}

/// [`remote_deck_for`] against the deck list at `path`.
fn remote_deck_in(
    endpoint: &Endpoint,
    remote: &dot_agent_deck::daemon_client::RemoteEndpoint,
    path: PathBuf,
) -> Result<
    dot_agent_deck::daemon_start::RemoteDeck<dot_agent_deck::remote::SystemSshExecutor>,
    String,
> {
    let entry = crate::upgrade::remote_entry_for(endpoint, &path)?;
    Ok(
        dot_agent_deck::daemon_start::RemoteDeck::for_endpoint(remote, entry.binary.as_ref())
            .recording_to(path, entry),
    )
}

/// What a failed deck-list lookup means for a check or a start on
/// `endpoint`'s host: the app does not know which `dot-agent-deck` to run
/// there, so it runs none.
fn deck_list_problem(
    endpoint: &Endpoint,
    failure: dot_agent_deck::daemon_start::StartFailure,
    error: String,
) -> dot_agent_deck::daemon_start::StartProblem {
    dot_agent_deck::daemon_start::StartProblem {
        failure,
        message: format!(
            "The app could not read this deck's entry in the deck list (remotes.toml), so it does not know which dot-agent-deck to run on {}.",
            dot_agent_deck::daemon_start::host_label(endpoint)
        ),
        detail: Some(error),
    }
}

/// Start `endpoint`'s daemon through the shared procedure
/// (`dot_agent_deck::daemon_start`, issue #1490), wherever the deck lives: on
/// this machine with the app's own build, or on a remote deck's host over ssh
/// with the deck's own ssh details and socket. The tunnel is not touched here;
/// the snapshot after a start reaches the new daemon through it as usual.
pub(crate) async fn start_deck_daemon(endpoint: &Endpoint) -> StartOutcome {
    match endpoint {
        Endpoint::Local(local) => {
            let state_dir = dot_agent_deck::config::state_dir();
            let state_dir_for_spawn = state_dir.clone();
            dot_agent_deck::daemon_start::start_local(
                local,
                &state_dir,
                move || spawn_daemon_with_state_dir(&state_dir_for_spawn),
                DAEMON_POLL_INTERVAL,
                DAEMON_START_POLL_TIMEOUT,
            )
            .await
        }
        // PRD #2662 M9b: its cluster runs it, and the app does not start it.
        Endpoint::Cluster(deck) => {
            StartOutcome::Failed(dot_agent_deck::daemon_start::StartProblem {
                failure: dot_agent_deck::daemon_start::StartFailure::StartFailed,
                message: format!(
                    "{} runs in its cluster, which starts it: the app does not start it.",
                    dot_agent_deck::deck_list::shown_field(&deck.name)
                ),
                detail: None,
            })
        }
        Endpoint::Remote(remote) => {
            let remote = remote.clone();
            let lookup = endpoint.clone();
            tokio::task::spawn_blocking(move || {
                let deck = match remote_deck_for(&lookup, &remote) {
                    Ok(deck) => deck,
                    Err(error) => {
                        return StartOutcome::Failed(deck_list_problem(
                            &lookup,
                            dot_agent_deck::daemon_start::StartFailure::StartFailed,
                            error,
                        ));
                    }
                };
                dot_agent_deck::daemon_start::start_remote(&deck, Default::default())
            })
            .await
            .unwrap_or_else(|error| {
                StartOutcome::Failed(dot_agent_deck::daemon_start::StartProblem {
                    failure: dot_agent_deck::daemon_start::StartFailure::StartFailed,
                    message: "The start stopped unexpectedly, so the app does not know whether the daemon is running."
                        .into(),
                    detail: Some(error.to_string()),
                })
            })
        }
    }
}

/// PRD #2662 M9b: why the deck in a cluster named `name` is not connected:
/// `problem`, what its link last said (a missing `kubectl`, a forward that
/// ended), or that it is being opened. The client offers Reconnect.
pub(crate) fn cluster_disconnected_reason(
    name: &str,
    problem: Option<String>,
) -> DisconnectedReason {
    DisconnectedReason::Unknown(dot_agent_deck::daemon_start::StartProblem {
        failure: dot_agent_deck::daemon_start::StartFailure::CheckFailed,
        message: problem.unwrap_or_else(|| {
            format!(
                "Opening {} through kubectl port-forward.",
                dot_agent_deck::deck_list::shown_field(name)
            )
        }),
        detail: None,
    })
}

/// Start `endpoint`'s daemon and return what it did with the deck's snapshot
/// afterwards — the sequence the overview's **Start daemon** runs.
pub(crate) async fn start_and_snapshot(
    endpoint: &Endpoint,
    links: &DaemonLinks,
) -> (StartOutcome, DesktopSnapshot) {
    // Bumped on both sides of the start: a check or an unconnected snapshot
    // begun before or during it describes the deck from before it.
    links.forget_reason(endpoint);
    let outcome = start_deck_daemon(endpoint).await;
    links.forget_reason(endpoint);
    if let StartOutcome::Failed(problem) = &outcome {
        // The desktop's log is its stderr (no tracing subscriber runs here).
        eprintln!(
            "dot-agent-deck-desktop: starting the daemon on {} failed ({:?}): {}{}",
            dot_agent_deck::daemon_start::host_label(endpoint),
            problem.failure,
            safe_message(&problem.message),
            problem
                .detail
                .as_deref()
                .map(|detail| format!(" — {}", safe_message(detail)))
                .unwrap_or_default()
        );
    }
    let snapshot = match &outcome {
        // A daemon now answers at this address, so nothing held about the one
        // that was not answering a moment ago describes it. Drop the link
        // before the snapshot that will re-establish it.
        StartOutcome::Started | StartOutcome::AlreadyRunning => {
            links.invalidate(endpoint).await;
            snapshot_of(endpoint, links).await
        }
        StartOutcome::Failed(problem) => {
            let reason = links.disconnected_reason(endpoint).await;
            failed_start_snapshot(endpoint, problem, &reason)
        }
    };
    (outcome, snapshot)
}

/// The snapshot after a failed start: the failure's sentence as the
/// connection's error and its technical detail — the spawn error, what ssh
/// printed — as the error's detail, so neither is dropped (PR #1623 review).
fn failed_start_snapshot(
    endpoint: &Endpoint,
    problem: &dot_agent_deck::daemon_start::StartProblem,
    reason: &DisconnectedReason,
) -> DesktopSnapshot {
    let mut snapshot = disconnected_snapshot_because(endpoint, &problem.message, reason);
    snapshot.connection.error_detail = problem.detail.as_deref().map(safe_message);
    snapshot
}

/// Snapshot the selected deck, and start a daemon for it if nothing is
/// answering — on this machine or, since issue #1490, on a remote deck's host.
///
/// # ONE capture, found by the sweep the third identity audit asked for
///
/// This read the applied selection **three times across two awaits** — once
/// inside the opening `get_snapshot`, once for the address to spawn at, and
/// once inside the closing `get_snapshot`. A settings save landing mid-bootstrap
/// could therefore decide "deck A is not answering" and then start a daemon at
/// **deck B's** address, reporting the result as B's. Same shape as
/// `crate::stop_agent_action`'s, one module over. The scope is captured once,
/// and every step below acts on its endpoint.
pub(crate) async fn bootstrap(options: &BootstrapOptions, links: &DaemonLinks) -> DesktopSnapshot {
    let scope = crate::dto::DeckScope::selected();
    let current = snapshot_of(scope.endpoint(), links).await;
    if current.connection.status != ConnectionStatus::Disconnected || !options.start_if_missing {
        return current;
    }
    start_and_snapshot(scope.endpoint(), links).await.1
}

/// Reconnect ONE deck: drop the link held for it and snapshot it afresh
/// (issue #1994).
///
/// What a deck's own Reconnect button does. It used to reach [`bootstrap`],
/// which answers the selected deck whichever deck's button was pressed, and
/// the webview then reset its whole fleet around that answer. This names its
/// deck and touches that deck's link alone: every other deck keeps its held
/// link and its watcher, as the TUI's reconnect leaves every daemon but the
/// one it is attached to.
///
/// The invalidation is the "re" in reconnect: a held link can describe a
/// daemon that has since gone or wedged, and the user pressed the button
/// because the deck looked wrong, so the snapshot below handshakes against
/// whatever answers at the address now.
///
/// And the deck's watcher is told to answer its next emit from a fresh
/// listing (PR #2322 review). Its subscription is a connection of its own and
/// is left running: while it is open it is the answering daemon's, since a
/// replaced daemon closes it and the watcher then starts its view over. What
/// the nudge removes is a watcher emitting its incrementally folded list
/// after this fresh snapshot, which would let the user's Reconnect be
/// answered by the very state they pressed it to replace. A deck in its
/// retry wait has no subscription and no view to refresh; its next
/// establishment lists afresh anyway.
///
/// # The fleet can change while the handshake is out
///
/// An `[endpoints]` save that drops this deck while the handshake is out has
/// already torn its link and its tunnel down, and the snapshot below would put
/// a fresh link back for a deck nothing observes (PR #2322 review). So when
/// the deck is no longer in the fleet afterwards, the link this re-opened is
/// dropped, the transport is released, and nothing is published.
///
/// The check is the deck's own MEMBERSHIP ([`crate::dto::DeckScope::still_in_fleet`]),
/// not the fleet's epoch that `target_deck_snapshot` compares. The snapshot
/// describes this deck alone, so another deck leaving meanwhile says nothing
/// against it: refusing then would fail a healthy deck, and dropping its link
/// could take one its watcher had just re-established.
pub(crate) async fn reconnect_and_snapshot(
    scope: &crate::dto::DeckScope,
    state: &crate::terminal::DesktopState,
) -> Result<DesktopSnapshot, String> {
    scope.still_in_fleet()?;
    let endpoint = scope.endpoint();
    // PRD #2662 M9b review P2-2: a deck in a cluster keeps its transport up
    // through its own supervised forward, so a held lease never reads as
    // dead and would be reused with the keys it opened with. The person's
    // Reconnect drops it, so the next establishment opens afresh: the client
    // Secret read again (new keys after a rotation) and a new forward. A
    // routine handshake does not come through here, and keeps the lease.
    if matches!(endpoint, Endpoint::Cluster(_)) {
        state.tunnels.release(endpoint).await;
    }
    state.daemon.invalidate(endpoint).await;
    let snapshot = snapshot_of(endpoint, &state.daemon).await;
    if let Err(left) = scope.still_in_fleet() {
        state.daemon.invalidate(endpoint).await;
        crate::endpoint_test::release_if_not_observed(&state.tunnels, endpoint).await;
        return Err(left);
    }
    state.request_refetch(&endpoint.identity());
    Ok(snapshot)
}

/// The allowance switches' test guard, for `terminal`'s tests of the held
/// client's admission under Connect anyway.
#[cfg(all(test, unix))]
pub(crate) use tests::AllowanceGuard;

#[cfg(test)]
mod tests {
    use super::*;
    use dot_agent_deck::daemon_client::LocalEndpoint;
    use std::sync::{Mutex, MutexGuard};

    /// The env var and the session flag are both process-global, so the tests
    /// that write either one take this first. Under nextest each test owns its
    /// own process and the lock is free; under a plain `cargo test` the whole
    /// module shares one process and without it a test that sets the env var
    /// would be read by a test asserting it is unset.
    static ALLOWANCE_LOCK: Mutex<()> = Mutex::new(());

    /// Holds the lock and restores BOTH switches on drop, including on a panic,
    /// so one failing assertion cannot leave the rest of the module armed.
    pub(crate) struct AllowanceGuard(#[allow(dead_code)] MutexGuard<'static, ()>);

    impl AllowanceGuard {
        pub(crate) fn acquire() -> Self {
            let guard = ALLOWANCE_LOCK
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            clear_allowance_switches();
            Self(guard)
        }
    }

    impl Drop for AllowanceGuard {
        fn drop(&mut self) {
            clear_allowance_switches();
        }
    }

    fn clear_allowance_switches() {
        // SAFETY: every test that touches the variable holds `ALLOWANCE_LOCK`,
        // so no other thread in this process is reading the environment here.
        unsafe { std::env::remove_var(BUILD_MISMATCH_BYPASS_ENV) };
        set_session_build_mismatch_allowance(false);
    }

    /// A Hello that agreed on the protocol and reports `stamp` as its build.
    /// The zero-agent summary is there so the refusal path renders its full
    /// recovery sentence rather than the could-not-report one.
    fn hello_with_build(stamp: Option<&str>) -> AttachResponse {
        let mut response = AttachResponse::hello(PROTOCOL_VERSION)
            .with_running_agents(RunningAgentsSummary::default());
        response.build_version = stamp.map(str::to_string);
        response
    }

    fn set_bypass_env(value: Option<&str>) {
        // SAFETY: as above — guarded by `ALLOWANCE_LOCK`.
        unsafe {
            match value {
                Some(value) => std::env::set_var(BUILD_MISMATCH_BYPASS_ENV, value),
                None => std::env::remove_var(BUILD_MISMATCH_BYPASS_ENV),
            }
        }
    }

    /// A deck one declared contract break behind this build, stamped however you
    /// like.
    ///
    /// Two things had to be separable to test issue #801 at all, and this is the
    /// half that carries the contract: the stamp is now an argument to the
    /// *other* helper, because it no longer decides anything.
    fn hello_one_break_behind(stamp: Option<&str>) -> AttachResponse {
        let mut response = hello_from_a_deck_one_declared_break_behind()
            .with_running_agents(RunningAgentsSummary::default());
        response.build_version = stamp.map(str::to_string);
        response
    }

    /// Issue #801, the measured false positive: two builds that agree about the
    /// contract connect however far apart their git-describe stamps are.
    ///
    /// The pair is the one from the issue — a branch cut after v0.39.0's content
    /// landed but before its tag was applied, so `git describe` named `0.38.0`
    /// while `git diff v0.39.0 HEAD -- src/` was **empty**. Under the old
    /// classification the release keys `(0, 38)` and `(0, 39)` differed and the
    /// connection was refused; the contract is identical, so it is not.
    ///
    /// The `-dirty` half matters too: a stamp is dirty for an unsaved buffer, and
    /// a rebuild of an unchanged tree is a different stamp again.
    #[test]
    fn stamps_a_release_apart_connect_when_the_contract_agrees() {
        let _guard = AllowanceGuard::acquire();
        let info = classify_handshake(
            &hello_with_build(Some("0.39.0-g1ea0fe7")),
            "0.38.0-gfa02054-dirty",
            BuildMismatchAllowance::Refuse,
        );
        assert_eq!(
            info.status,
            ConnectionStatus::Connected,
            "two identical contracts must not be refused for where a tag sits: {:?}",
            info.error
        );
        assert!(info.error.is_none(), "{:?}", info.error);
        assert!(!info.build_stamp_mismatch_only);
    }

    /// And the half that stops this being a classifier that only ever says yes:
    /// a declared contract break refuses even when the two stamps are a *patch*
    /// apart — the case the release-key comparison passed silently.
    ///
    /// This is the shape issue #801 names as the one nothing could see. The wire
    /// is identical, both sides report the same `PROTOCOL_VERSION`, and the
    /// digits the old check read are equal; the only difference is a break
    /// somebody declared.
    #[test]
    fn a_declared_break_refuses_even_within_one_release() {
        let _guard = AllowanceGuard::acquire();
        let info = classify_handshake(
            &hello_one_break_behind(Some("0.39.0-g1111111")),
            "0.39.0-g2222222",
            BuildMismatchAllowance::Refuse,
        );
        assert_eq!(info.status, ConnectionStatus::Incompatible);
        let error = info.error.expect("a refusal says why");
        assert!(
            error.contains("This daemon is older than this app"),
            "{error}"
        );
        let detail = info.error_detail.expect("the break is named in the detail");
        // `last()`, not `[0]`: `hello_from_a_deck_one_declared_break_behind`
        // makes its older deck by `pop()`ing the tail, so the break it withholds
        // is the LAST declared one. Those were the same element while
        // `CONTRACT_BREAKS` held a single entry, and stopped being the same at
        // the second — asserting on `[0]` was reading the fixture's intent off a
        // coincidence.
        let withheld = dot_agent_deck::daemon_protocol::CONTRACT_BREAKS
            .last()
            .expect("the fixture withholds a declared break, so there is one");
        assert!(
            detail.contains(withheld),
            "the detail names the withheld break {withheld}: {detail}"
        );
        assert!(
            info.build_stamp_mismatch_only,
            "the protocol agreed, so `Connect anyway` stays available"
        );
    }

    /// The deck's KIND no longer changes the verdict (issue #801, superseding
    /// PRD #741 M8).
    ///
    /// M8 let a remote deck connect through a stamp difference because the
    /// remedy a refusal offered — Replace daemon — is not available on a host
    /// you do not own. That reasoning was about the *stamp*, which now refuses
    /// nobody of either kind. What is left refusing is a declared break, which
    /// is not noise for either kind, so the answer is one answer.
    #[test]
    fn a_declared_break_refuses_whatever_the_deck_kind() {
        let _guard = AllowanceGuard::acquire();
        // One classifier, one reply, one verdict — and `classify_handshake` has
        // no endpoint parameter left to make it two.
        let info = classify_handshake(
            &hello_one_break_behind(Some("0.39.0-gdeadbee")),
            "0.39.0-gcafe123",
            BuildMismatchAllowance::Refuse,
        );
        assert_eq!(info.status, ConnectionStatus::Incompatible);
        let error = info.error.expect("the refusal says why");
        assert!(
            error.contains("could misread some of what this daemon reports"),
            "what a decoding wire cannot rule out is stated rather than implied: {error}"
        );
        // The refusal comes first, as a fact (maintainer, PR #1451): "the two
        // can still exchange information" read as "it will connect", which it
        // does not unless the user chooses Connect anyway.
        assert!(
            error.starts_with("This daemon is older than this app. The app has not connected"),
            "the refusal leads: {error}"
        );
        assert!(!error.contains("exchange information"), "{error}");
        // Which buttons to press depends on the screen — Replace daemon is
        // only rendered for a local deck — so the crate's sentence names none
        // and the webview adds the ones it shows (`connectionRemedy.ts`).
        for button in ["Replace daemon", "Connect anyway", "Reconnect"] {
            assert!(!error.contains(button), "{button}: {error}");
        }
        let detail = info.error_detail.expect("the builds are in the detail");
        assert!(detail.contains("0.39.0-gdeadbee"), "{detail}");
        assert!(detail.contains("0.39.0-gcafe123"), "{detail}");
    }

    /// The words a refused connection puts in front of a user must be ones the
    /// user can act on (CLAUDE.md rule 21).
    ///
    /// Found by hand on 2026-10-01: an app meeting an older daemon showed
    /// `contract mismatch: the daemon is behind this app across
    /// 505-unsolicited-work-done-label-reworded. Protocol 10 matched on both
    /// sides, so the frames decode — …`. A user cannot act on a
    /// `CONTRACT_BREAKS` slug or a protocol number. So the sentence says which
    /// side is older, what that means, and what to do, in plain words, and the
    /// technical facts move to `error_detail`, which the screens show behind a
    /// disclosure. The classification is untouched — only where each fact is
    /// written.
    ///
    /// "Plain words" is checked as: no digit at all (a slug starts with one,
    /// and so does every protocol number and stamp), and none of the words a
    /// maintainer reads in the code rather than on the screen.
    #[test]
    fn a_refusal_says_which_side_is_older_in_plain_words_and_keeps_the_jargon_in_the_detail() {
        fn assert_plain(case: &str, sentence: &str) {
            assert!(
                !sentence.chars().any(|c| c.is_ascii_digit()),
                "{case}: no slug, protocol number, stamp or count in the sentence: {sentence}"
            );
            let lower = sentence.to_lowercase();
            for jargon in [
                "contract",
                "protocol",
                "mismatch",
                "hello",
                "frames",
                "stamp",
                "declared",
                "handshake",
            ] {
                assert!(
                    !lower.contains(jargon),
                    "{case}: `{jargon}` is developer vocabulary: {sentence}"
                );
            }
        }
        let _guard = AllowanceGuard::acquire();
        let withheld = dot_agent_deck::daemon_protocol::CONTRACT_BREAKS
            .last()
            .expect("there is a declared break to withhold");

        // The maintainer's case: the daemon is the older build.
        let info = classify_handshake(
            &hello_one_break_behind(Some("0.41.0-gdeadbee")),
            "0.42.0-gcafe123",
            BuildMismatchAllowance::Refuse,
        );
        assert_eq!(info.status, ConnectionStatus::Incompatible);
        let error = info.error.clone().expect("a refusal says why");
        assert_plain("daemon older", &error);
        assert!(
            error.contains("This daemon is older than this app"),
            "names the older side: {error}"
        );
        assert!(
            error.contains("Update the daemon"),
            "says what to do: {error}"
        );
        let detail = info.error_detail.clone().expect("the jargon is kept");
        assert!(detail.contains(withheld), "{detail}");
        assert!(
            detail.contains(&format!("protocol {PROTOCOL_VERSION}")),
            "{detail}"
        );
        assert!(detail.contains("0.41.0-gdeadbee"), "{detail}");
        assert!(detail.contains("0.42.0-gcafe123"), "{detail}");

        // The other direction: the daemon declares a break this app predates.
        let mut ahead = hello_with_build(Some("0.43.0-gdeadbee"));
        ahead.contract_breaks = Some(
            dot_agent_deck::daemon_protocol::CONTRACT_BREAKS
                .iter()
                .map(|entry| (*entry).to_string())
                .chain(["9999-a-break-this-build-predates".to_string()])
                .collect(),
        );
        let info = classify_handshake(&ahead, "0.42.0-gcafe123", BuildMismatchAllowance::Refuse);
        let error = info.error.clone().expect("a refusal says why");
        assert_plain("app older", &error);
        assert!(
            error.contains("This app is older than the daemon"),
            "{error}"
        );
        assert!(error.contains("Update the app"), "{error}");
        assert!(
            info.error_detail
                .expect("the jargon is kept")
                .contains("9999-a-break-this-build-predates")
        );

        // Connected anyway: still plain, and says what the choice costs.
        let info = classify_handshake(
            &hello_one_break_behind(Some("0.41.0-gdeadbee")),
            "0.42.0-gcafe123",
            BuildMismatchAllowance::Session,
        );
        let error = info
            .error
            .clone()
            .expect("the caveat survives the override");
        assert_plain("connected anyway", &error);
        assert!(error.contains("for this session"), "{error}");
        assert!(error.contains("may be wrong"), "{error}");

        // A protocol difference, in each direction and with no number at all.
        for (reported, older) in [
            (
                Some(PROTOCOL_VERSION - 1),
                "This daemon is older than this app",
            ),
            (
                Some(PROTOCOL_VERSION + 1),
                "This app is older than the daemon",
            ),
            (None, "This daemon is older than this app"),
        ] {
            let mut response = hello_with_build(Some("0.30.0-gdeadbee"));
            response.server_version = reported;
            let info =
                classify_handshake(&response, "0.42.0-gcafe123", BuildMismatchAllowance::Refuse);
            let case = format!("protocol {reported:?}");
            let error = info.error.clone().expect("a refusal says why");
            assert_plain(&case, &error);
            assert!(error.contains(older), "{case}: {error}");
            assert!(error.contains("cannot work together"), "{case}: {error}");
            let detail = info.error_detail.expect("the numbers are kept");
            assert!(
                detail.contains(&format!("protocol {PROTOCOL_VERSION}")),
                "{case}: {detail}"
            );
            if let Some(reported) = reported {
                assert!(detail.contains(&reported.to_string()), "{case}: {detail}");
            }
        }

        // The daemon turned the app away itself.
        let mut rejected = AttachResponse::hello(PROTOCOL_VERSION);
        rejected.ok = false;
        rejected.error = Some("daemon is shutting down".into());
        let info = classify_handshake(&rejected, "0.42.0-gcafe123", BuildMismatchAllowance::Refuse);
        let error = info.error.clone().expect("a refusal says why");
        assert_plain("rejected", &error);
        assert!(error.contains("The daemon turned this app away"), "{error}");
        assert!(
            info.error_detail
                .expect("the daemon's own words are kept")
                .contains("daemon is shutting down")
        );
    }

    /// The direction is named, because the two directions call for different
    /// actions from whoever reads the sentence — and when each side has a break
    /// the other lacks (two branches), neither is "older", so the sentence says
    /// they differ and asks for the same version of both rather than picking a
    /// side to blame. Both lists still reach the detail.
    #[test]
    fn the_refusal_names_which_side_is_behind() {
        let _guard = AllowanceGuard::acquire();
        let mut diverged = hello_with_build(Some("0.39.0-gdeadbee"));
        diverged.contract_breaks = Some(vec!["999-a-break-this-build-predates".to_string()]);
        let info = classify_handshake(&diverged, "0.39.0-gcafe123", BuildMismatchAllowance::Refuse);
        let error = info.error.expect("a refusal says why");
        assert!(
            error.contains("This daemon and this app are different versions")
                && error.contains("Run the same version of both"),
            "two builds that each lack the other's break: {error}"
        );
        let detail = info.error_detail.expect("both lists are in the detail");
        assert!(
            detail.contains("The daemon lacks") && detail.contains("This app lacks"),
            "{detail}"
        );
        assert!(
            detail.contains("999-a-break-this-build-predates"),
            "{detail}"
        );
    }

    /// The reply a REAL released daemon sends, classified.
    ///
    /// Captured verbatim from `dot-agent-deck 0.40.2 daemon hello` on
    /// 2026-09-15 — the current release at the time issue #801 was fixed, and
    /// the daemon a user of this app is most likely to meet. It is a literal
    /// rather than a constructed fixture because the property under test is
    /// about a build this repo can no longer produce: it reports
    /// `server_version: 9` and carries no `contract_breaks` key at all.
    ///
    /// What it pins is that the reply still DESERIALIZES — a field added to
    /// `AttachResponse` must stay additive — and that the refusal it now earns
    /// comes from the PROTOCOL FLOOR rather than from this classifier.
    ///
    /// **It used to assert that the capture CONNECTS, and that assertion was
    /// correct until issue #1049 took `PROTOCOL_VERSION` from 9 to 10.** The
    /// capture reports 9, so every released daemon through `0.40.2` is now
    /// refused before the contract lists are ever compared. That is the version
    /// floor doing its job, not issue #801's false positive returning — and the
    /// distinction is the whole point of keeping this capture: the refusal must
    /// be the "cannot work together" one with the protocol numbers in its
    /// detail, because named compatibility breaks there would mean the
    /// classifier had reached a peer it should never have got to.
    ///
    /// The property the old assertion protected — that omitting the field is
    /// not itself a refusal — moved to
    /// [`a_same_protocol_peer_that_omits_the_contract_list_connects`], which is
    /// where it can still be shown. Do not fold the two back together: this one
    /// is evidence about a build that exists, and that one is about a code path.
    #[test]
    fn the_real_v0_40_2_daemon_hello_is_refused_by_the_protocol_floor() {
        let _guard = AllowanceGuard::acquire();
        let captured = r#"{"ok":true,"server_version":9,"build_version":"0.40.2-g7e87d7f","daemon_version":"0.40.2"}"#;
        let response: AttachResponse =
            serde_json::from_str(captured).expect("a released daemon's reply must still decode");
        // The captured literal, NOT `PROTOCOL_VERSION`: pinning it to the
        // constant is what made this test fail the moment #1049 moved it, and
        // the capture's value is a fact about a released build that no later
        // bump can change.
        assert_eq!(response.server_version, Some(9));
        assert!(
            response.contract_breaks.is_none(),
            "the capture is only evidence while it predates the field"
        );

        let info = classify_handshake(
            &response,
            "0.40.1-ga41acea6-dirty",
            BuildMismatchAllowance::Refuse,
        );
        assert_eq!(info.status, ConnectionStatus::Incompatible);
        let error = info.error.expect("a protocol mismatch must be reported");
        assert!(
            error.contains("This daemon is older than this app, and the two cannot work together"),
            "the floor must refuse this, not the contract classifier: {error}"
        );
        assert!(!info.build_stamp_mismatch_only);
        let detail = info.error_detail.expect("the numbers are in the detail");
        assert!(
            detail.contains("the daemon reports protocol 9"),
            "the floor must refuse this, not the contract classifier: {detail}"
        );
        assert!(
            !detail.contains("compatibility breaks"),
            "the contract lists must never be compared across a protocol gap: {detail}"
        );
    }

    /// Omitting `contract_breaks` is not itself a refusal.
    ///
    /// This is the half of the old capture test that survived issue #1049's
    /// `PROTOCOL_VERSION` bump, and it matters because
    /// `ContractComparison::Undeclared` reads an absent list as "connect" — an
    /// assumption its own doc flags as an assumption. Every other fixture here
    /// goes through `AttachResponse::hello`, which POPULATES the list, so
    /// without this test nothing at the handshake layer exercises the absent
    /// case at all.
    ///
    /// Constructed rather than captured, deliberately: a real build old enough
    /// to omit the field is also old enough to fail the protocol floor, so the
    /// two properties can no longer be shown by the same peer.
    #[test]
    fn a_same_protocol_peer_that_omits_the_contract_list_connects() {
        let _guard = AllowanceGuard::acquire();
        let mut response = hello_with_build(Some("0.40.1-gdeadbee"));
        response.contract_breaks = None;

        let info = classify_handshake(
            &response,
            "0.40.1-ga41acea6-dirty",
            BuildMismatchAllowance::Refuse,
        );
        assert_eq!(
            info.status,
            ConnectionStatus::Connected,
            "a peer that declares nothing must not be refused for the silence: {:?}",
            info.error
        );
        assert!(info.error.is_none(), "{:?}", info.error);
    }

    /// A hostile deck cannot write whatever it likes into the connection banner.
    ///
    /// The break names on one side of a divergence are PEER-supplied — they are
    /// what the deck declared and this build did not — and the banner scrubs its
    /// sentence with `safe_message`, which removes general category `Cc` and lets
    /// `Cf` (the bidi controls) through. A right-to-left override in one would
    /// reverse everything printed after it, which is PRD #741 final audit F4's
    /// finding about `build_version` reached by a new route. Length is the other
    /// half: a peer may send as many entries as a 16 MiB frame holds.
    ///
    /// Both are bounded at the render, not hoped about — see [`named_breaks`].
    #[test]
    fn a_hostile_contract_list_reaches_the_banner_as_neither_bidi_nor_a_flood() {
        let _guard = AllowanceGuard::acquire();
        let mut hostile = hello_with_build(Some("0.39.0-gdeadbee"));
        let mut declared: Vec<String> = dot_agent_deck::daemon_protocol::CONTRACT_BREAKS
            .iter()
            .map(|entry| (*entry).to_string())
            .collect();
        declared.push("999-\u{202e}drowssap".to_string());
        declared.extend((0..500).map(|n| format!("{n}-flood-entry")));
        hostile.contract_breaks = Some(declared);

        let info = classify_handshake(&hostile, "0.39.0-gcafe123", BuildMismatchAllowance::Refuse);
        // The sentence carries nothing the peer sent; the names live only in
        // the detail, which is where the bounds below now have to hold.
        let sentence = info.error.expect("a divergence refuses");
        assert!(!sentence.contains("flood"), "{sentence:?}");
        let error = info.error_detail.expect("the names are in the detail");

        assert!(
            !error.contains('\u{202e}'),
            "the override reached the banner: {error:?}"
        );
        assert!(
            !error.contains("drowssap"),
            "a name this app will not vouch for must not be printed at all: {error:?}"
        );
        assert!(
            error.contains("and 497 more"),
            "the rest must be counted rather than listed: {error:?}"
        );
        assert!(
            error.len() < 600,
            "a banner sentence must stay readable, got {} bytes",
            error.len()
        );
    }

    /// And when nothing the peer sent is printable, the count is all that is
    /// said — never an empty list that reads as "no breaks".
    #[test]
    fn an_entirely_unprintable_contract_list_is_reported_as_a_count() {
        let _guard = AllowanceGuard::acquire();
        let mut hostile = hello_with_build(Some("0.39.0-gdeadbee"));
        let mut declared: Vec<String> = dot_agent_deck::daemon_protocol::CONTRACT_BREAKS
            .iter()
            .map(|entry| (*entry).to_string())
            .collect();
        declared.push("\u{202e}\u{0007}".to_string());
        declared.push("A".repeat(200));
        hostile.contract_breaks = Some(declared);

        let error = classify_handshake(&hostile, "0.39.0-gcafe123", BuildMismatchAllowance::Refuse)
            .error_detail
            .expect("a divergence names its breaks in the detail");
        assert!(
            error.contains("2 break(s) it did not name in a readable form"),
            "{error:?}"
        );
        assert!(!error.contains('\u{202e}'), "{error:?}");
        assert!(!error.contains("AAAA"), "{error:?}");
    }

    /// A deck that predates the declaration connects, and that is deliberate.
    ///
    /// Every released daemon up to `v0.40.2` omits the field. Refusing them for
    /// saying nothing would relocate issue #801's false positive rather than
    /// remove it — see `ContractComparison::Undeclared`, which states the
    /// residual the arm costs.
    #[test]
    fn a_deck_that_declares_no_contract_at_all_connects() {
        let _guard = AllowanceGuard::acquire();
        let mut older = hello_with_build(Some("0.40.2-gfeedfac"));
        older.contract_breaks = None;
        let info = classify_handshake(&older, "0.41.0-gcafe123", BuildMismatchAllowance::Refuse);
        assert_eq!(info.status, ConnectionStatus::Connected);
        assert!(info.error.is_none(), "{:?}", info.error);
    }

    /// `PROTOCOL_VERSION` is the hard floor for **every** deck kind, and the
    /// remote demotion does not reach it (PRD #741 M8).
    ///
    /// This is the one thing no policy, switch or endpoint kind may bypass —
    /// the order in `classify_handshake` IS the security property.
    #[test]
    fn a_remote_deck_is_still_refused_on_a_protocol_mismatch() {
        let _guard = AllowanceGuard::acquire();
        set_bypass_env(Some("1"));
        let response = AttachResponse::hello(PROTOCOL_VERSION + 1);

        let info = classify_handshake(
            &response,
            response.build_version.as_deref().unwrap(),
            build_mismatch_allowance(),
        );

        assert_eq!(info.status, ConnectionStatus::Incompatible);
        assert!(
            !info.build_stamp_mismatch_only,
            "a wire mismatch must never advertise an override"
        );
        assert!(info.error.unwrap().contains("cannot work together"));
    }

    /// A daemon advertising every project verb offers the project surfaces; one
    /// advertising none withholds them with a named reason (PRD #741 M8).
    ///
    /// The withhold reason is derived from the ADVERTISED SET and not from a
    /// version digit or a stamp, which is the whole of issue #801's middle
    /// layer.
    #[test]
    fn project_actions_gate_on_the_advertised_capability_set() {
        let _guard = AllowanceGuard::acquire();
        // Built from `DESKTOP_PROJECT_CAPABILITIES` — the set this gate reads —
        // rather than from `AttachResponse::with_capabilities()`, which
        // advertises whatever the LOCAL platform's daemon can do.
        // `DAEMON_CAPABILITIES` is deliberately shorter on Windows (PRD #819
        // strikes `prepare-orchestration` and `start-prepared-agent` there, for want
        // of a DACL implementation), so "the full set" and "everything the
        // desktop needs" are the same list on Unix and different lists on
        // Windows — and this test is about the second one. It failed on
        // `build-windows` for exactly that reason, and only became visible once
        // the crate compiled there again.
        let mut full = AttachResponse::hello(PROTOCOL_VERSION);
        full.capabilities = Some(
            DESKTOP_PROJECT_CAPABILITIES
                .iter()
                .map(|capability| capability.to_string())
                .collect(),
        );
        assert_eq!(
            classify_handshake(
                &full,
                full.build_version.as_deref().unwrap(),
                BuildMismatchAllowance::Refuse,
            )
            .project_actions_reason,
            None,
            "a daemon advertising the full set has nothing to explain"
        );

        let bare = AttachResponse::hello(PROTOCOL_VERSION);
        let reason = classify_handshake(
            &bare,
            bare.build_version.as_deref().unwrap(),
            BuildMismatchAllowance::Refuse,
        )
        .project_actions_reason
        .expect("an unadvertised daemon withholds every verb");
        assert!(
            reason.contains("cannot offer projects or activate orchestrations"),
            "the reason says what cannot be done: {reason}"
        );
        assert!(
            !reason.contains(dot_agent_deck::daemon_protocol::CAP_LIST_PROJECTS),
            "no wire verb is named to the user (issue #1045): {reason}"
        );
        assert!(
            reason.contains("stay visible and usable"),
            "a degraded deck is not a broken deck: {reason}"
        );
    }

    /// PRD #2662 M9a: a deck in a cluster withholds its folder and project
    /// verbs on purpose. Its New agent flow is still offered, since it starts
    /// from a repository, and its projects say why they are not there rather
    /// than calling the deck too old.
    #[test]
    fn a_cluster_deck_offers_new_agent_and_explains_its_missing_projects() {
        let _guard = AllowanceGuard::acquire();
        use dot_agent_deck::daemon_protocol::{
            CAP_CLUSTER_DECK, CLUSTER_WITHHELD_CAPABILITIES, DAEMON_CAPABILITIES,
        };
        // What `for_deck` advertises for a deck in a cluster.
        let mut hello = AttachResponse::hello(PROTOCOL_VERSION);
        hello.capabilities = Some(
            DAEMON_CAPABILITIES
                .iter()
                .filter(|c| !CLUSTER_WITHHELD_CAPABILITIES.contains(c))
                .chain([&CAP_CLUSTER_DECK])
                .map(|c| c.to_string())
                .collect(),
        );
        let classified = classify_handshake(
            &hello,
            hello.build_version.as_deref().unwrap(),
            BuildMismatchAllowance::Refuse,
        );
        assert_eq!(classified.new_agent_reason, None);
        let reason = classified
            .project_actions_reason
            .expect("projects are withheld");
        assert!(
            reason.contains("cluster") && reason.contains("repository"),
            "{reason}"
        );
        assert!(!reason.contains("too old"), "{reason}");
    }

    /// PRD #1223 U1: a deck that does not advertise `list-directories` has no
    /// directory step in the New agent flow now that the typed path is gone,
    /// so its connection says why and the deck step disables it. A deck that
    /// does advertise it has nothing to explain.
    #[test]
    fn a_deck_without_the_listing_verb_is_not_offered_to_the_new_agent_flow() {
        let _guard = AllowanceGuard::acquire();
        let mut listing = AttachResponse::hello(PROTOCOL_VERSION);
        listing.capabilities = Some(vec![
            dot_agent_deck::daemon_protocol::CAP_LIST_DIRECTORIES.to_string(),
        ]);
        assert_eq!(
            classify_handshake(
                &listing,
                listing.build_version.as_deref().unwrap(),
                BuildMismatchAllowance::Refuse,
            )
            .new_agent_reason,
            None,
        );

        let bare = AttachResponse::hello(PROTOCOL_VERSION);
        let reason = classify_handshake(
            &bare,
            bare.build_version.as_deref().unwrap(),
            BuildMismatchAllowance::Refuse,
        )
        .new_agent_reason
        .expect("an unadvertised daemon cannot be browsed");
        assert!(
            !reason.contains(dot_agent_deck::daemon_protocol::CAP_LIST_DIRECTORIES),
            "no wire verb is named to the user (CLAUDE.md rule 21): {reason}"
        );
        assert!(
            reason.contains("too old") && reason.contains("update the daemon"),
            "the reason says why in the user's terms and what to do: {reason}"
        );
        assert!(
            !reason.to_lowercase().contains("type"),
            "the reason must not send the user to a typed path that no longer exists: {reason}"
        );
    }

    /// Issue #1240: the connection says whether the deck honours the
    /// directory browser's listing options, from what its `Hello` advertised —
    /// so a deck at the release before them is browsed exactly as before, and
    /// a failed handshake offers nothing.
    #[test]
    fn the_connection_says_whether_the_deck_honours_listing_options() {
        use dot_agent_deck::daemon_protocol::{CAP_LIST_DIRECTORIES, CAP_LIST_DIRECTORIES_OPTIONS};
        let _guard = AllowanceGuard::acquire();
        let classify = |capabilities: &[&str]| {
            let mut hello = AttachResponse::hello(PROTOCOL_VERSION);
            hello.capabilities = Some(capabilities.iter().map(|cap| cap.to_string()).collect());
            classify_handshake(
                &hello,
                hello.build_version.as_deref().unwrap(),
                BuildMismatchAllowance::Refuse,
            )
            .listing_options
        };
        assert!(classify(&[
            CAP_LIST_DIRECTORIES,
            CAP_LIST_DIRECTORIES_OPTIONS
        ]));
        assert!(!classify(&[CAP_LIST_DIRECTORIES]));
        let bare = AttachResponse::hello(PROTOCOL_VERSION);
        assert!(
            !classify_handshake(
                &bare,
                bare.build_version.as_deref().unwrap(),
                BuildMismatchAllowance::Refuse,
            )
            .listing_options
        );
    }

    /// PRD #2557: the connection says whether the deck has fleet views, from
    /// what its `Hello` advertised, so the dashboard offers Fleet only against
    /// a daemon that serves it.
    #[test]
    fn the_connection_says_whether_the_deck_has_fleet_views() {
        use dot_agent_deck::daemon_protocol::CAP_FLEET_VIEW;
        let _guard = AllowanceGuard::acquire();
        let classify = |capabilities: &[&str]| {
            let mut hello = AttachResponse::hello(PROTOCOL_VERSION);
            hello.capabilities = Some(capabilities.iter().map(|cap| cap.to_string()).collect());
            classify_handshake(
                &hello,
                hello.build_version.as_deref().unwrap(),
                BuildMismatchAllowance::Refuse,
            )
            .fleet_view
        };
        assert!(classify(&[CAP_FLEET_VIEW]));
        assert!(!classify(&[]));
    }

    /// PRD #2662: the connection says whether the deck is in a cluster, so
    /// Settings has a Substrate section only for such a deck.
    #[test]
    fn the_connection_says_whether_the_deck_is_in_a_cluster() {
        use dot_agent_deck::daemon_protocol::{CAP_CLUSTER_DECK, CAP_FLEET_VIEW};
        let _guard = AllowanceGuard::acquire();
        let classify = |capability: &str| {
            let mut hello = AttachResponse::hello(PROTOCOL_VERSION);
            hello.capabilities = Some(vec![capability.to_string()]);
            classify_handshake(
                &hello,
                hello.build_version.as_deref().unwrap(),
                BuildMismatchAllowance::Refuse,
            )
            .cluster_deck
        };
        assert!(classify(CAP_CLUSTER_DECK));
        assert!(!classify(CAP_FLEET_VIEW));
    }

    /// A PARTIAL set is withheld too, and names only what is absent.
    ///
    /// The four verbs are one flow. A daemon with three of them can get a user
    /// as far as a launch that then fails, which is worse than saying so first.
    #[test]
    fn a_partly_advertised_daemon_withholds_the_project_surfaces() {
        let _guard = AllowanceGuard::acquire();
        let mut partial = AttachResponse::hello(PROTOCOL_VERSION);
        partial.capabilities = Some(vec![
            dot_agent_deck::daemon_protocol::CAP_LIST_PROJECTS.to_string(),
            dot_agent_deck::daemon_protocol::CAP_RESOLVE_PROJECT.to_string(),
        ]);

        let reason = classify_handshake(
            &partial,
            partial.build_version.as_deref().unwrap(),
            BuildMismatchAllowance::Refuse,
        )
        .project_actions_reason
        .expect("three of four is not four");

        assert!(
            !reason.contains(dot_agent_deck::daemon_protocol::CAP_PREPARE_ORCHESTRATION),
            "no capability string is shown (issue #1045): {reason}"
        );
        assert!(
            !reason.contains(dot_agent_deck::daemon_protocol::CAP_PREPARE_WORKFLOW),
            "the legacy capability string is never shown: {reason}"
        );
        assert!(
            !reason.contains(dot_agent_deck::daemon_protocol::CAP_LIST_PROJECTS),
            "what IS advertised is not listed as missing: {reason}"
        );
    }

    #[test]
    fn matching_hello_is_connected() {
        let response = AttachResponse::hello(PROTOCOL_VERSION);
        let info = classify_handshake(
            &response,
            response.build_version.as_deref().unwrap(),
            BuildMismatchAllowance::Refuse,
        );
        assert_eq!(info.status, ConnectionStatus::Connected);
        assert!(info.error.is_none());
        assert!(!info.build_stamp_mismatch_only);
    }

    #[test]
    fn protocol_mismatch_is_visible_and_never_treated_as_disconnected() {
        let response = AttachResponse::hello(PROTOCOL_VERSION + 1);
        let info = classify_handshake(
            &response,
            response.build_version.as_deref().unwrap(),
            BuildMismatchAllowance::Refuse,
        );
        assert_eq!(info.status, ConnectionStatus::Incompatible);
        assert!(info.error.unwrap().contains("cannot work together"));
    }

    /// The live-agent count still reaches the webview, which is where the
    /// Replace daemon guidance is now written: whether that button is on screen
    /// depends on the screen and the deck kind, which this classifier cannot see
    /// (`desktop/src/lib/connectionRemedy.ts`).
    #[test]
    fn zero_agent_contract_mismatch_points_to_safe_replacement() {
        let _guard = AllowanceGuard::acquire();
        let info = classify_handshake(
            &hello_one_break_behind(Some("0.39.0-gdeadbee")),
            "desktop-other-build",
            BuildMismatchAllowance::Refuse,
        );
        assert_eq!(info.status, ConnectionStatus::Incompatible);
        assert_eq!(info.running_agent_count, Some(0));
        let error = info.error.unwrap();
        assert!(
            error.contains("This daemon is older than this app"),
            "{error}"
        );
        assert!(!error.contains("Replace daemon"), "{error}");
    }

    /// Issue #801: replacement is refused while agents are live, and that is
    /// correct — but it used to be the ONLY thing offered, which left a user
    /// with nine running agents no way into the app at all. The override is
    /// still advertised here, and the screens say why Replace daemon is absent.
    #[test]
    fn live_agent_contract_mismatch_blocks_replacement() {
        let _guard = AllowanceGuard::acquire();
        let mut response = hello_from_a_deck_one_declared_break_behind();
        response.running_agents = Some(RunningAgentsSummary {
            count: 2,
            names: vec!["coder".into(), "tester".into()],
            forecast: Vec::new(),
            ids: Vec::new(),
        });
        let info = classify_handshake(
            &response,
            "desktop-other-build",
            BuildMismatchAllowance::Refuse,
        );
        assert_eq!(info.status, ConnectionStatus::Incompatible);
        assert_eq!(info.running_agent_count, Some(2));
        assert!(
            info.build_stamp_mismatch_only,
            "Connect anyway stays offered"
        );
    }

    /// A declared break is downgraded to a warning, not silence: the deck
    /// connects, but the connection message still names the break and both
    /// builds so the caveat survives for the whole session.
    #[test]
    fn bypassed_contract_mismatch_connects_and_keeps_the_warning_visible() {
        let _guard = AllowanceGuard::acquire();
        let info = classify_handshake(
            &hello_one_break_behind(Some("0.39.0-gdeadbee")),
            "desktop-other-build",
            BuildMismatchAllowance::Env,
        );
        assert_eq!(info.status, ConnectionStatus::Connected);
        let error = info.error.expect("bypass must not swallow the mismatch");
        assert!(
            error.contains("This daemon is older than this app"),
            "{error}"
        );
        assert!(error.contains("Connected anyway because"), "{error}");
        assert!(error.contains(BUILD_MISMATCH_BYPASS_ENV), "{error}");
        let detail = info.error_detail.expect("the detail survives the bypass");
        assert!(detail.contains("0.39.0-gdeadbee"), "{detail}");
    }

    /// The in-app override says so in its own words. Naming the env var here
    /// would tell a user who pressed a button to go looking for a shell
    /// variable they never set — and a `.app` launched from Finder could not
    /// have received one anyway (issue #801).
    #[test]
    fn session_override_connects_and_names_itself_rather_than_the_env_var() {
        let _guard = AllowanceGuard::acquire();
        let mut response = hello_from_a_deck_one_declared_break_behind();
        response.running_agents = Some(RunningAgentsSummary {
            count: 9,
            names: vec!["coder".into()],
            forecast: Vec::new(),
            ids: Vec::new(),
        });
        let info = classify_handshake(
            &response,
            "desktop-other-build",
            BuildMismatchAllowance::Session,
        );
        assert_eq!(info.status, ConnectionStatus::Connected);
        let error = info
            .error
            .expect("the override must not swallow the mismatch");
        assert!(
            error.contains("This daemon is older than this app"),
            "{error}"
        );
        assert!(
            error.contains("You chose to connect anyway for this session"),
            "{error}"
        );
        assert!(error.contains("may be wrong"), "{error}");
        assert!(!error.contains(BUILD_MISMATCH_BYPASS_ENV), "{error}");
    }

    /// The load-bearing one. The bypass exists to relax a *stamp* comparison
    /// once the wire is known to agree; it must never let an actually
    /// incompatible protocol through, because that is the check that keeps a
    /// newer client from misreading an older daemon's frames.
    #[test]
    fn bypass_never_rescues_a_protocol_mismatch() {
        let response = AttachResponse::hello(PROTOCOL_VERSION + 1);
        for allowance in [BuildMismatchAllowance::Env, BuildMismatchAllowance::Session] {
            let info = classify_handshake(&response, "desktop-other-build", allowance);
            assert_eq!(info.status, ConnectionStatus::Incompatible, "{allowance:?}");
            assert!(
                info.error.unwrap().contains("cannot work together"),
                "{allowance:?}"
            );
        }
    }

    /// The other half of the same property, and the one the UI reads: a
    /// protocol mismatch must not ADVERTISE an override either. Offering
    /// Connect anyway there would put a button on screen that cannot work —
    /// pressing it re-runs the handshake and gets refused again — and would
    /// teach the user that the wire check is negotiable. It is not.
    #[test]
    fn protocol_mismatch_never_advertises_an_override() {
        let response = AttachResponse::hello(PROTOCOL_VERSION + 1);
        for allowance in [
            BuildMismatchAllowance::Refuse,
            BuildMismatchAllowance::Env,
            BuildMismatchAllowance::Session,
        ] {
            let info = classify_handshake(&response, "desktop-other-build", allowance);
            assert!(!info.build_stamp_mismatch_only, "{allowance:?}");
        }
    }

    /// A Hello the daemon itself rejected is not a stamp problem either, so it
    /// carries no override — the stamp branch is never even reached.
    #[test]
    fn rejected_hello_never_advertises_an_override() {
        let mut response = AttachResponse::hello(PROTOCOL_VERSION);
        response.ok = false;
        response.error = Some("daemon is shutting down".into());
        let info = classify_handshake(
            &response,
            response.build_version.as_deref().unwrap(),
            BuildMismatchAllowance::Refuse,
        );
        assert_eq!(info.status, ConnectionStatus::Incompatible);
        assert!(!info.build_stamp_mismatch_only);
    }

    /// What the UI switches on: the protocol agreed and the disagreement is
    /// above the wire, so an override is legitimate. True whether or not one is
    /// already armed — the flag describes the mismatch, not the response to it.
    ///
    /// **The field is still spelled `build_stamp_mismatch_only`** and is named
    /// for what used to set it. Since issue #801 a build-stamp difference sets
    /// nothing at all and this is set by a declared contract break; the name is
    /// kept because it is the key the webview switches `Connect anyway` on.
    #[test]
    fn contract_mismatch_advertises_an_overridable_refusal() {
        let _guard = AllowanceGuard::acquire();
        let response = hello_one_break_behind(Some("0.39.0-gdeadbee"));
        for allowance in [
            BuildMismatchAllowance::Refuse,
            BuildMismatchAllowance::Env,
            BuildMismatchAllowance::Session,
        ] {
            let info = classify_handshake(&response, "desktop-other-build", allowance);
            assert!(info.build_stamp_mismatch_only, "{allowance:?}");
        }
    }

    /// A daemon that reports no build stamp at all is still refused on the
    /// contract, and the bypass covers it the same way — otherwise the escape
    /// hatch would have a hole exactly where the least is known about the peer.
    ///
    /// The absent stamp is now only a hole in the *sentence*, which says
    /// `unreported` rather than pretending to a value. It is no longer a hole in
    /// the classification: the contract is what was compared.
    #[test]
    fn bypass_covers_an_unreported_daemon_stamp() {
        let _guard = AllowanceGuard::acquire();
        let response = hello_one_break_behind(None);
        let info = classify_handshake(&response, "desktop-build", BuildMismatchAllowance::Env);
        assert_eq!(info.status, ConnectionStatus::Connected);
        assert!(info.build_stamp_mismatch_only);
        assert!(info.error_detail.unwrap().contains("unreported"));
    }

    /// Only `1` and `true` arm it. An unset variable, an empty string, or a
    /// stray value leaves the refusal in place: this is a switch someone turns
    /// on deliberately, not one they trip over.
    #[test]
    fn bypass_env_is_opt_in_and_ignores_stray_values() {
        let _guard = AllowanceGuard::acquire();
        for (value, expected) in [
            (None, false),
            (Some(""), false),
            (Some("0"), false),
            (Some("yes"), false),
            (Some("1"), true),
            (Some("true"), true),
        ] {
            set_bypass_env(value);
            assert_eq!(env_allows_build_mismatch(), expected, "value {value:?}");
        }
    }

    /// The runtime allowance is honoured on its own, with no environment at
    /// all — which is the entire point: a `.app` launched from Finder inherits
    /// no shell environment, so the env var was never a remedy a user could
    /// reach (issue #801).
    #[test]
    fn session_allowance_is_honoured_without_the_env_var() {
        let _guard = AllowanceGuard::acquire();
        assert_eq!(build_mismatch_allowance(), BuildMismatchAllowance::Refuse);

        allow_build_mismatch_this_session();

        assert_eq!(build_mismatch_allowance(), BuildMismatchAllowance::Session);
        let response = AttachResponse::hello(PROTOCOL_VERSION)
            .with_running_agents(RunningAgentsSummary::default());
        let info = classify_handshake(&response, "desktop-other-build", build_mismatch_allowance());
        assert_eq!(info.status, ConnectionStatus::Connected);
    }

    /// The two switches are independent: neither one clears or requires the
    /// other, and either alone is enough. A developer's env var keeps working
    /// exactly as before, and a user's in-app confirmation does not depend on
    /// it.
    #[test]
    fn env_and_session_switches_are_independent() {
        let _guard = AllowanceGuard::acquire();
        assert_eq!(build_mismatch_allowance(), BuildMismatchAllowance::Refuse);

        set_bypass_env(Some("1"));
        assert_eq!(build_mismatch_allowance(), BuildMismatchAllowance::Env);

        set_bypass_env(None);
        assert_eq!(build_mismatch_allowance(), BuildMismatchAllowance::Refuse);

        set_session_build_mismatch_allowance(true);
        assert_eq!(build_mismatch_allowance(), BuildMismatchAllowance::Session);

        // Both armed is still allowed, and still names one reason rather than
        // inventing a third.
        set_bypass_env(Some("true"));
        assert!(build_mismatch_allowance().allows());

        set_session_build_mismatch_allowance(false);
        assert_eq!(build_mismatch_allowance(), BuildMismatchAllowance::Env);
    }

    /// The session allowance survives into the NEXT handshake rather than the
    /// one that was refused: nothing caches a verdict, so classifying the same
    /// response again after arming it connects.
    #[test]
    fn the_next_handshake_after_arming_the_session_allowance_connects() {
        let _guard = AllowanceGuard::acquire();
        let response = hello_one_break_behind(Some("0.39.0-gdeadbee"));

        let refused =
            classify_handshake(&response, "desktop-other-build", build_mismatch_allowance());
        assert_eq!(refused.status, ConnectionStatus::Incompatible);
        assert!(refused.build_stamp_mismatch_only);

        allow_build_mismatch_this_session();

        let retried =
            classify_handshake(&response, "desktop-other-build", build_mismatch_allowance());
        assert_eq!(retried.status, ConnectionStatus::Connected);
        assert!(
            retried
                .error
                .expect("the caveat must survive the override")
                .contains("This daemon is older than this app")
        );
    }

    /// The case issue #801 was filed about, at every distance a stamp can sit.
    ///
    /// A released daemon and a branch desktop, agreeing about the contract:
    /// connect, silently — under EVERY allowance, because this must be the
    /// ordinary verdict and not something an override rescues. The list runs
    /// from a rebuild of one commit through a whole MINOR apart, which is the
    /// distance the old release-key comparison refused and the distance issue
    /// #801 measured a false positive at.
    #[test]
    fn a_stamp_difference_at_any_distance_connects_silently() {
        for (desktop, daemon) in [
            ("0.39.0-ga0165f8", "0.39.0-g1ea0fe7"),
            ("0.39.0-49-ga0165f8", "0.39.0-g1ea0fe7"),
            ("0.39.0-49-ga0165f8-dirty", "0.39.0-g1ea0fe7"),
            ("0.39.2-ga0165f8", "0.39.0-g1ea0fe7"),
            // The issue's own pair: a branch cut before v0.39.0's tag was
            // applied, against the daemon that tag names.
            ("0.38.0-gfa02054-dirty", "0.39.0-g1ea0fe7"),
            // And the other direction, plus a major boundary for good measure.
            ("0.40.0-g1ea0fe7", "0.39.0-ga0165f8"),
            ("1.9.2-ga0165f8", "2.0.0-g1ea0fe7"),
        ] {
            for allowance in [
                BuildMismatchAllowance::Refuse,
                BuildMismatchAllowance::Env,
                BuildMismatchAllowance::Session,
            ] {
                let case = format!("{desktop} vs {daemon} under {allowance:?}");
                let info = classify_handshake(&hello_with_build(Some(daemon)), desktop, allowance);
                assert_eq!(info.status, ConnectionStatus::Connected, "{case}");
                assert!(!info.build_stamp_mismatch_only, "{case}");
                assert!(info.error.is_none(), "{case}: {:?}", info.error);
            }
        }
    }

    /// The declared break is what must keep prompting — and must keep offering
    /// the override, because the wire itself still agreed.
    ///
    /// This replaces a test that asserted the same thing of a differing MINOR
    /// digit. The digit was a proxy for "somebody declared a break", since only
    /// a declared break bumps it while `0.x`; this reads the declaration
    /// itself, so it holds on a branch whose tag has not been applied yet and on
    /// a build with no tags at all.
    #[test]
    fn a_declared_break_still_prompts_with_an_override() {
        let _guard = AllowanceGuard::acquire();
        let info = classify_handshake(
            &hello_one_break_behind(Some("0.39.0-g1ea0fe7")),
            "0.39.0-ga0165f8",
            BuildMismatchAllowance::Refuse,
        );
        assert_eq!(info.status, ConnectionStatus::Incompatible);
        assert!(info.build_stamp_mismatch_only);
        let error = info.error.unwrap();
        assert!(
            error.contains("This daemon is older than this app"),
            "{error}"
        );
    }

    /// An unreadable stamp is no longer a refusal, on either side.
    ///
    /// It used to be, and the reason it used to be is instructive: the old
    /// comparison needed to parse release digits out of both stamps, and could
    /// only connect on positive evidence that both had parsed and matched — so
    /// anything it could not read fell back to the prompt. Nothing parses a
    /// stamp any more, so a nightly build, a truncated stamp, or a deck that
    /// reports no stamp at all is simply a deck whose contract this build can
    /// still compare.
    ///
    /// Worth keeping as a test rather than deleting with the parser: these are
    /// the exact inputs that produced a refusal a user could not act on, and
    /// `None` in particular is what a deck built from a `.git`-less tarball
    /// reports.
    #[test]
    fn an_unreadable_stamp_no_longer_refuses_on_either_side() {
        let _guard = AllowanceGuard::acquire();
        for (desktop, daemon) in [
            ("0.39.0-ga0165f8", Some("nightly")),
            ("nightly", Some("0.39.0-g1ea0fe7")),
            ("0.39-ga0165f8", Some("0.39.0-g1ea0fe7")),
            ("0.39.0.1-ga0165f8", Some("0.39.0-g1ea0fe7")),
            ("", Some("0.39.0-g1ea0fe7")),
            ("0.39.0-ga0165f8", None),
        ] {
            let case = format!("{desktop} vs {daemon:?}");
            let info = classify_handshake(
                &hello_with_build(daemon),
                desktop,
                BuildMismatchAllowance::Refuse,
            );
            assert_eq!(info.status, ConnectionStatus::Connected, "{case}");
            assert!(!info.build_stamp_mismatch_only, "{case}");
            assert!(info.error.is_none(), "{case}: {:?}", info.error);
        }
    }

    /// And the same inputs still refuse when a declared break separates them:
    /// an unreadable stamp does not become a way *through* the contract check.
    #[test]
    fn an_unreadable_stamp_is_not_a_way_past_a_declared_break() {
        let _guard = AllowanceGuard::acquire();
        for daemon in [Some("nightly"), None] {
            let info = classify_handshake(
                &hello_one_break_behind(daemon),
                "nightly",
                BuildMismatchAllowance::Refuse,
            );
            assert_eq!(
                info.status,
                ConnectionStatus::Incompatible,
                "{daemon:?} must still be refused on the contract"
            );
        }
    }

    // -----------------------------------------------------------------------
    // The LIVE connect path, over a scripted socket.
    //
    // Every test above hands `classify_handshake` a fabricated `AttachResponse`,
    // which pins the classifier and says nothing about whether `hello()` — the
    // function that actually connects, frames a `Hello` and decodes the reply —
    // routes a real daemon's answer through it. `hello()` is a private
    // `async fn` and `trusted_daemon()` is `pub(crate)`, so this can only be an
    // in-crate unit test; there is no Tauri e2e harness to reach it from
    // outside (PRD #819, *Testing: what rule 4 means here*).
    //
    // Every item in this section is `#[cfg(unix)]`, helpers included: the
    // scripted daemon is a `tokio::net::UnixListener`, which does not exist on
    // Windows, and `scratch_socket` has no caller once the tests are gated off.
    // The live connect path is therefore unverified on Windows: `hello()` is
    // not itself gated, and the `IpcStream::connect` it calls is a **named
    // pipe** there rather than a Unix socket, so what is missing on Windows is
    // the test, not the code.
    // -----------------------------------------------------------------------

    /// A one-shot daemon: accept one connection, read one request frame, answer
    /// with `response`. Returns the request bytes it was sent, so the test can
    /// assert what the desktop actually asked for rather than only what it did
    /// with the answer.
    ///
    /// It binds a plain `tokio::net::UnixListener` rather than
    /// `platform::ipc::IpcListener`, deliberately: that helper flips the
    /// **process umask** around its `bind(2)` to create the inode owner-only,
    /// and a process-global umask is exactly the wrong thing under a plain
    /// `cargo test`, where the whole module shares one process. Measured: with
    /// the umask at `0o177`, a sibling test's `create_dir_all` produced a
    /// directory with no execute bit and the next `bind` in it failed `EACCES`.
    /// Nothing here needs the owner-only inode — the socket lives in a
    /// per-test temp directory and no daemon is trusting it.
    #[cfg(unix)]
    async fn scripted_daemon(
        listener: tokio::net::UnixListener,
        response: AttachResponse,
    ) -> Vec<u8> {
        use dot_agent_deck::daemon_protocol::{KIND_REQ, KIND_RESP, read_frame, write_frame};
        let (stream, _peer) = listener.accept().await.expect("accept one client");
        let (mut reader, mut writer) = stream.into_split();
        let (kind, payload) = read_frame(&mut reader)
            .await
            .expect("read the request frame")
            .expect("the client sent a frame");
        assert_eq!(kind, KIND_REQ, "the desktop must open with a request frame");
        let encoded = serde_json::to_vec(&response).expect("serialize the reply");
        write_frame(&mut writer, KIND_RESP, &encoded)
            .await
            .expect("answer the client");
        payload
    }

    /// A socket path inside a fresh temp directory, plus the directory itself so
    /// the caller can clean it up. Deliberately short: a Unix socket path is
    /// capped near 100 bytes, and a long temp root silently fails to bind.
    #[cfg(unix)]
    fn scratch_socket(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("dad-{tag}-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create the scratch dir");
        let socket = dir.join("s");
        (dir, socket)
    }

    /// The happy path, end to end over a real socket: `hello()` connects, sends
    /// a `Hello` carrying this build's own protocol version and stamp, and hands
    /// the daemon's reply to the classifier.
    #[cfg(unix)]
    #[tokio::test]
    async fn hello_frames_a_real_request_and_classifies_the_reply_it_gets_back() {
        let (dir, socket) = scratch_socket("hello-ok");
        let listener = tokio::net::UnixListener::bind(&socket).expect("bind");
        let client_build = dot_agent_deck::build_id::local_build_id();
        let mut reply = AttachResponse::hello(PROTOCOL_VERSION)
            .with_running_agents(RunningAgentsSummary::default());
        reply.build_version = Some(client_build.clone());
        // PRD #819 M5/M6: the reply is also where the capability set is
        // advertised, which is why `hello()` carries the response out rather
        // than dropping it after classification.
        reply.capabilities = Some(vec![
            dot_agent_deck::daemon_protocol::CAP_LIST_PROJECTS.to_string(),
            dot_agent_deck::daemon_protocol::CAP_RESOLVE_PROJECT.to_string(),
            dot_agent_deck::daemon_protocol::CAP_PREPARE_WORKFLOW.to_string(),
        ]);
        let daemon = tokio::spawn(scripted_daemon(listener, reply));

        let (info, response) = hello(&socket).await.expect("the handshake must complete");

        assert_eq!(info.status, ConnectionStatus::Connected);
        assert!(info.error.is_none(), "{:?}", info.error);
        assert_eq!(info.server_protocol_version, Some(PROTOCOL_VERSION));

        // What the desktop actually put on the wire.
        let request = daemon.await.expect("the scripted daemon must finish");
        let request: serde_json::Value =
            serde_json::from_slice(&request).expect("the request must be JSON");
        assert_eq!(request["op"], "hello");
        assert_eq!(request["client_version"], PROTOCOL_VERSION);
        assert_eq!(request["client_build_version"], client_build);

        // And the reply reaches the caller intact, so `trusted_daemon()` can
        // seed the client's capability cache from THIS handshake instead of
        // spending a second `Hello` re-learning it.
        let capabilities = dot_agent_deck::daemon_client::DaemonCapabilities::from_hello(&response);
        assert!(capabilities.is_advertised());
        assert!(capabilities.supports(dot_agent_deck::daemon_protocol::CAP_PREPARE_WORKFLOW));

        std::fs::remove_dir_all(dir).ok();
    }

    /// The refusal path over the same socket: a daemon speaking a different
    /// protocol version is refused by the live path, not merely by the
    /// classifier in isolation — and it advertises no override, because the wire
    /// check is not negotiable.
    #[cfg(unix)]
    #[tokio::test]
    async fn hello_refuses_a_real_daemon_on_a_different_protocol_version() {
        let (dir, socket) = scratch_socket("hello-proto");
        let listener = tokio::net::UnixListener::bind(&socket).expect("bind");
        let daemon = tokio::spawn(scripted_daemon(
            listener,
            AttachResponse::hello(PROTOCOL_VERSION + 1),
        ));

        let (info, _response) = hello(&socket).await.expect("the exchange still completes");

        assert_eq!(info.status, ConnectionStatus::Incompatible);
        let error = info.error.expect("a refusal must say why");
        assert!(
            error.contains("This app is older than the daemon"),
            "{error}"
        );
        let detail = info.error_detail.expect("the numbers are in the detail");
        assert!(
            detail.contains(&format!(
                "the daemon reports protocol {}",
                PROTOCOL_VERSION + 1
            )),
            "the detail must name the version the daemon reported: {detail}"
        );
        assert!(!info.build_stamp_mismatch_only);

        daemon.await.expect("the scripted daemon must finish");
        std::fs::remove_dir_all(dir).ok();
    }

    /// No daemon at all is a transport error rather than a classification, and
    /// it must surface as `Err` instead of being dressed up as some verdict —
    /// `get_snapshot` turns it into the disconnected snapshot.
    #[cfg(unix)]
    #[tokio::test]
    async fn hello_reports_a_missing_daemon_as_a_transport_failure() {
        let (dir, socket) = scratch_socket("hello-gone");
        let error = hello(&socket).await.expect_err("nothing is listening");
        assert!(!error.is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    /// The load-bearing property, re-pinned at the new boundary: relaxing the
    /// STAMP comparison must not relax the WIRE check. A pair the release check
    /// would wave through is still refused, with no override advertised, for
    /// every allowance value.
    #[test]
    fn protocol_mismatch_still_refuses_a_release_compatible_pair() {
        let mut response = hello_with_build(Some("0.39.0-g1ea0fe7"));
        response.server_version = Some(PROTOCOL_VERSION + 1);
        for allowance in [
            BuildMismatchAllowance::Refuse,
            BuildMismatchAllowance::Env,
            BuildMismatchAllowance::Session,
        ] {
            let info = classify_handshake(&response, "0.39.0-ga0165f8", allowance);
            assert_eq!(info.status, ConnectionStatus::Incompatible, "{allowance:?}");
            assert!(!info.build_stamp_mismatch_only, "{allowance:?}");
            assert!(
                info.error.unwrap().contains("cannot work together"),
                "{allowance:?}"
            );
        }
    }
    // -----------------------------------------------------------------------
    // PRD #741 M4(a) — the held link
    // -----------------------------------------------------------------------

    /// Bind a scripted daemon's socket at a mode the trust check accepts.
    ///
    /// `establish()` runs `verify_endpoint_trusted` on the inode before it
    /// connects (M2's property 2, which M4(a) moves off the per-refresh path
    /// without moving it out of the way), so a fixture socket left at the
    /// ambient umask would be refused before any handshake happened. Restating
    /// 0o600 afterwards rather than borrowing `IpcListener::bind`'s
    /// umask-before-bind dance, for the reason `scripted_daemon` already gives:
    /// that dance flips a PROCESS-global umask.
    #[cfg(unix)]
    fn bind_trusted(socket: &std::path::Path) -> tokio::net::UnixListener {
        use std::os::unix::fs::PermissionsExt;
        let listener = tokio::net::UnixListener::bind(socket).expect("bind the scripted daemon");
        std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))
            .expect("restate 0o600 on the socket inode");
        listener
    }

    /// A scripted daemon that answers `replies.len()` connections, one request
    /// each, in order — and then returns how many it accepted.
    ///
    /// One request each is not a simplification: the real daemon's
    /// `handle_connection` reads exactly ONE frame, dispatches it and returns,
    /// which is the finding that decided this milestone's shape. A helper that
    /// looped on one connection would be modelling a daemon that does not
    /// exist.
    ///
    /// The one exception is the daemon's own: a `Hello { follow_on: true }` —
    /// what the held client's gate opens every listing, start, attach and
    /// subscription with (PRD #1666 part 2) — is answered with the `Hello` this
    /// daemon last gave, plus `hello-follow-on`, and the request after it on
    /// the same connection takes the next scripted reply. So a gated request
    /// still costs one connection and one reply from `replies`.
    #[cfg(unix)]
    async fn scripted_daemon_sequence(
        listener: tokio::net::UnixListener,
        replies: Vec<AttachResponse>,
    ) -> usize {
        use dot_agent_deck::daemon_protocol::{KIND_REQ, KIND_RESP, read_frame, write_frame};
        let mut accepted = 0usize;
        let mut last_hello: Option<AttachResponse> = None;
        for reply in replies {
            let (stream, _peer) = listener.accept().await.expect("accept one client");
            accepted += 1;
            let (mut reader, mut writer) = stream.into_split();
            let (kind, payload) = read_frame(&mut reader)
                .await
                .expect("read the request frame")
                .expect("the client sent a frame");
            assert_eq!(kind, KIND_REQ);
            let request: AttachRequest =
                serde_json::from_slice(&payload).expect("decode the request");
            match request {
                AttachRequest::Hello {
                    follow_on: true, ..
                } => {
                    let gate = with_follow_on(last_hello.clone().unwrap_or_else(matching_hello));
                    let encoded = serde_json::to_vec(&gate).expect("serialize the gate's Hello");
                    write_frame(&mut writer, KIND_RESP, &encoded)
                        .await
                        .expect("answer the gate's Hello");
                    let (kind, _payload) = read_frame(&mut reader)
                        .await
                        .expect("read the follow-on frame")
                        .expect("a passed gate sends its request");
                    assert_eq!(kind, KIND_REQ);
                }
                AttachRequest::Hello { .. } => last_hello = Some(reply.clone()),
                _ => {}
            }
            let encoded = serde_json::to_vec(&reply).expect("serialize the reply");
            write_frame(&mut writer, KIND_RESP, &encoded)
                .await
                .expect("answer the client");
        }
        accepted
    }

    /// `reply`, advertising `hello-follow-on` as well: what a protocol-12 daemon
    /// answers the `Hello` a gated request opens its connection with, so the
    /// request can follow on that connection (PRD #1666 part 2).
    #[cfg(unix)]
    fn with_follow_on(mut reply: AttachResponse) -> AttachResponse {
        let capabilities = reply.capabilities.get_or_insert_with(Vec::new);
        let follow_on = dot_agent_deck::daemon_protocol::CAP_HELLO_FOLLOW_ON;
        if !capabilities
            .iter()
            .any(|capability| capability == follow_on)
        {
            capabilities.push(follow_on.to_string());
        }
        reply
    }

    /// One row in a `ListAgents` reply. Only the fields the snapshot mapping
    /// reads are populated; the rest is what a freshly-spawned agent carries.
    #[cfg(unix)]
    fn listed_agent(id: &str, pane_id: &str) -> dot_agent_deck::daemon_client::AgentRecord {
        dot_agent_deck::daemon_client::AgentRecord {
            placement: None,
            input_held: None,
            input_discarded: None,
            project_config_exists: None,
            restore_warning: None,
            id: id.into(),
            pane_id_env: Some(pane_id.into()),
            display_name: None,
            cwd: None,
            tab_membership: None,
            agent_type: None,
            rows: 24,
            cols: 80,
            live: None,
            spawned_at_ms: None,
            cli_name: None,
            crashed: None,
            orchestrator_context_path: None,
            authoring_kind: None,
            inbox: None,
        }
    }

    /// A `Hello` reply this build classifies as `Connected`.
    #[cfg(unix)]
    fn matching_hello() -> AttachResponse {
        let mut reply = AttachResponse::hello(PROTOCOL_VERSION)
            .with_running_agents(RunningAgentsSummary::default());
        reply.build_version = Some(dot_agent_deck::build_id::local_build_id());
        reply
    }

    /// **The milestone.** Two `trusted()` calls against one endpoint take ONE
    /// handshake and open ONE connection — before M4(a) they took two of each,
    /// and the watcher took them up to 6.667 times a second.
    ///
    /// The scripted daemon is told to answer exactly one connection, so a
    /// regression that re-handshakes does not merely fail a counter: the second
    /// `trusted()` finds nothing accepting and reports a transport error.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_held_link_is_reused_and_costs_one_handshake() {
        let (dir, socket) = scratch_socket("m4a-reuse");
        let listener = bind_trusted(&socket);
        let daemon = tokio::spawn(scripted_daemon_sequence(listener, vec![matching_hello()]));

        let links = DaemonLinks::default();
        let endpoint = Endpoint::Local(LocalEndpoint::at(&socket));

        let first = links.trusted(&endpoint).await.expect("first establishment");
        let second = links.trusted(&endpoint).await.expect("the held link");

        assert!(
            Arc::ptr_eq(&first, &second),
            "the second call must hand back the SAME link, not an equal one"
        );
        assert_eq!(
            links.handshake_count(),
            1,
            "a held link must not re-handshake"
        );
        assert_eq!(
            daemon.await.expect("the scripted daemon must not panic"),
            1,
            "exactly one connection must have reached the daemon"
        );
        first.require_compatible().expect("classified as connected");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The property the whole-map lock existed for, kept after PRD #742 M3 split
    /// it: **two callers racing on the SAME deck still cost one handshake.**
    ///
    /// Its sibling above drives the two calls sequentially, so it measures the
    /// held-link cache and not the collapse — it would pass just as well with no
    /// serialisation at all. This one is the half M3 could break: the map lock is
    /// no longer held across establishment, so what stops a concurrent first-use
    /// from opening a second connection is the per-deck gate and nothing else.
    /// Without it both callers would miss the empty map and handshake, which is
    /// N ssh authentications for N tiles arriving at once on a remote deck.
    ///
    /// The script offers **two** replies while the assertion demands one
    /// connection, so a broken collapse fails on the count rather than hanging;
    /// a working one leaves the daemon waiting for a second client that never
    /// comes, which is why it is aborted rather than awaited.
    ///
    /// The cross-deck half — two callers on DIFFERENT decks never waiting for
    /// each other — is
    /// [`tests::an_unresponsive_deck_does_not_queue_another_decks_handshake`].
    #[cfg(unix)]
    #[tokio::test]
    async fn concurrent_first_uses_of_one_deck_still_collapse_into_one_handshake() {
        let (dir, socket) = scratch_socket("m3-collapse");
        let listener = bind_trusted(&socket);
        let daemon = tokio::spawn(scripted_daemon_sequence(
            listener,
            vec![matching_hello(), matching_hello()],
        ));

        let links = DaemonLinks::default();
        let endpoint = Endpoint::Local(LocalEndpoint::at(&socket));

        let (first, second) = tokio::join!(links.trusted(&endpoint), links.trusted(&endpoint));
        let first = first.expect("the racing caller that established");
        let second = second.expect("the racing caller that waited");

        daemon.abort();
        let _ = std::fs::remove_dir_all(dir);

        assert!(
            Arc::ptr_eq(&first, &second),
            "both racers must hold the SAME link, not two equal ones"
        );
        assert_eq!(
            links.handshake_count(),
            1,
            "concurrent first-uses of one deck must collapse into ONE handshake \
             — the per-deck gate is all that keeps this true now that the map \
             lock is not held across establishment"
        );
    }

    /// Invalidation is the other half: after it the next call handshakes again,
    /// against whatever is at the address now. This is what every replacement
    /// route goes through — the watcher losing its event stream, Stop, Replace,
    /// and the in-app build-mismatch allowance.
    #[cfg(unix)]
    #[tokio::test]
    async fn invalidating_a_link_makes_the_next_call_handshake_again() {
        let (dir, socket) = scratch_socket("m4a-invalidate");
        let listener = bind_trusted(&socket);
        let daemon = tokio::spawn(scripted_daemon_sequence(
            listener,
            vec![matching_hello(), matching_hello()],
        ));

        let links = DaemonLinks::default();
        let endpoint = Endpoint::Local(LocalEndpoint::at(&socket));

        let first = links.trusted(&endpoint).await.expect("first establishment");
        links.invalidate(&endpoint).await;
        let second = links
            .trusted(&endpoint)
            .await
            .expect("re-establishment after invalidation");

        assert!(
            !Arc::ptr_eq(&first, &second),
            "an invalidated link must not survive as the same object"
        );
        assert_eq!(links.handshake_count(), 2);
        assert_eq!(
            daemon.await.expect("the scripted daemon must not panic"),
            2,
            "the re-establishment must really have reconnected"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Scenario: two decks each hold a link, and Reconnect is pressed on one of
    /// them. That deck handshakes again, reports Connected and has its watcher
    /// told to list afresh; the other deck's held link is the same object
    /// afterwards, no handshake was spent on it and its watcher was told nothing
    /// (issue #1994, PR #2322 review).
    /// Scenario: The desktop holds the connection to a deck in a cluster, whose link keys were since replaced, and the person presses Reconnect on its banner. The held connection is let go, so the deck is opened afresh, reading the client Secret again and starting a new kubectl port-forward; a routine request for the deck before that reuses the held connection.
    #[spec::spec("cluster/link/009")]
    #[cfg(unix)]
    #[tokio::test]
    #[allow(
        clippy::await_holding_lock,
        reason = "the cluster-deck list's test lock only keeps tests in one process from sharing the list; nothing this test awaits takes it"
    )]
    async fn link_009_reconnect_opens_a_cluster_deck_afresh() {
        use dot_agent_deck::cluster_link::kubectl::KUBECTL_ENV;
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let _decks = crate::cluster_decks::tests::LIST
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        // SAFETY: nextest runs each test in a process of its own.
        unsafe { std::env::set_var(KUBECTL_ENV, "/nonexistent/dot-agent-deck-test/kubectl") };
        let deck = crate::cluster_decks::tests::deck("team", "abcdefgh");
        crate::cluster_decks::set(vec![deck.clone()]);
        let id = crate::cluster_decks::ClusterDeckId::of(&deck);
        crate::dto::apply_settings_selection(&crate::settings::DesktopSettings {
            endpoints: Some(crate::settings::EndpointSettings {
                remote: Vec::new(),
                selection: crate::settings::Selection::Cluster(id),
            }),
            ..crate::settings::DesktopSettings::default()
        });
        let endpoint = Endpoint::Cluster(deck);
        let state = crate::terminal::DesktopState::default();
        let held = state.tunnels.insert_stand_in(&endpoint).await;

        let again = state.tunnels.acquire(&endpoint).await.expect("held");
        assert!(
            Arc::ptr_eq(&held, &again),
            "a routine request reuses the held connection"
        );
        drop(again);

        let scope = crate::dto::DeckScope::resolve(Some(&deck_wire_id(&endpoint)))
            .expect("the cluster deck is observed");
        let _ = reconnect_and_snapshot(&scope, &state).await;
        assert_eq!(
            Arc::strong_count(&held),
            1,
            "Reconnect let the held connection go, so the deck is opened afresh"
        );
        assert_eq!(state.tunnels.held().await, 0);

        crate::dto::apply_settings_selection(&crate::settings::DesktopSettings::default());
        crate::cluster_decks::set(Vec::new());
        unsafe { std::env::remove_var(KUBECTL_ENV) };
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reconnecting_one_deck_re_handshakes_that_deck_and_leaves_the_other_held() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let (dir_a, socket_a) = scratch_socket("issue-1994-a");
        let (dir_b, socket_b) = scratch_socket("issue-1994-b");
        let daemon_a = tokio::spawn(scripted_daemon_sequence(
            bind_trusted(&socket_a),
            vec![
                matching_hello(),
                matching_hello(),
                AttachResponse::agent_records(vec![listed_agent("1", "pane-1")]),
            ],
        ));
        let daemon_b = tokio::spawn(scripted_daemon_sequence(
            bind_trusted(&socket_b),
            vec![matching_hello()],
        ));

        let state = crate::terminal::DesktopState::default();
        let links = &state.daemon;
        let deck_a = Endpoint::Local(LocalEndpoint::at(&socket_a));
        let deck_b = Endpoint::Local(LocalEndpoint::at(&socket_b));
        let held_a = links.trusted(&deck_a).await.expect("establish deck A");
        let held_b = links.trusted(&deck_b).await.expect("establish deck B");
        assert_eq!(links.handshake_count(), 2);
        // Each deck's watcher subscribes to its refetch nudge.
        let nudge_a = state.refetch_signal(&deck_a.identity());
        let nudge_b = state.refetch_signal(&deck_b.identity());

        // Deck A is the fleet's local deck, so it is observed.
        let _local_deck = crate::local_deck::test_override::point_local_deck_at(&socket_a);
        crate::dto::apply_settings_selection(&crate::settings::DesktopSettings::default());
        let scope = crate::dto::DeckScope::resolve(Some(&deck_wire_id(&deck_a)))
            .expect("deck A is observed");
        let snapshot = reconnect_and_snapshot(&scope, &state)
            .await
            .expect("nothing left the fleet");

        assert!(
            nudge_a
                .has_changed()
                .expect("deck A's nudge sender is held"),
            "the reconnected deck's watcher must list afresh rather than emit its folded view"
        );
        assert!(
            !nudge_b
                .has_changed()
                .expect("deck B's nudge sender is held"),
            "another deck's watcher is not told anything"
        );

        assert_eq!(snapshot.connection.status, ConnectionStatus::Connected);
        assert_eq!(snapshot.connection.deck_id, deck_wire_id(&deck_a));
        assert_eq!(snapshot.agents.len(), 1);
        assert_eq!(
            links.handshake_count(),
            3,
            "the reconnected deck handshakes once more, and nothing else does"
        );
        let after_a = links.trusted(&deck_a).await.expect("deck A is held again");
        assert!(
            !Arc::ptr_eq(&held_a, &after_a),
            "the reconnected deck must not keep the link it had"
        );
        let after_b = links.trusted(&deck_b).await.expect("deck B is still held");
        assert!(
            Arc::ptr_eq(&held_b, &after_b),
            "the other deck's link must survive another deck's Reconnect"
        );
        assert_eq!(links.handshake_count(), 3);
        assert_eq!(daemon_a.await.expect("deck A's daemon must not panic"), 3);
        assert_eq!(daemon_b.await.expect("deck B's daemon must not panic"), 1);
        let _ = std::fs::remove_dir_all(dir_a);
        let _ = std::fs::remove_dir_all(dir_b);
    }

    /// Scenario: Reconnect is pressed on a remote deck, and while its handshake
    /// is held a settings save drops that deck from the fleet. The reconnect
    /// reports that the deck left, and leaves neither a link nor a transport
    /// held for it (issue #1994, PR #2322 review).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_reconnect_whose_deck_left_the_fleet_meanwhile_keeps_nothing_for_it() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let (dir, socket) = scratch_socket("issue-1994-left");
        let listener = bind_trusted(&socket);
        let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let daemon = tokio::spawn(async move {
            use dot_agent_deck::daemon_protocol::{KIND_RESP, read_frame, write_frame};
            // The handshake, held until the fleet has moved…
            let (stream, _peer) = listener.accept().await.expect("accept the handshake");
            let (mut reader, mut writer) = stream.into_split();
            let _ = read_frame(&mut reader).await;
            let _ = accepted_tx.send(());
            let _ = release_rx.await;
            let encoded = serde_json::to_vec(&matching_hello()).expect("serialize the reply");
            let _ = write_frame(&mut writer, KIND_RESP, &encoded).await;
            // …then the listing, answered as a healthy deck answers it.
            scripted_daemon_sequence(
                listener,
                vec![AttachResponse::agent_records(vec![listed_agent(
                    "1", "pane-1",
                )])],
            )
            .await
        });

        let (settings, remote) = all_decks_with_one_remote_row("build-box.example.com");
        crate::dto::apply_settings_selection(&settings);
        let state = crate::terminal::DesktopState::default();
        state.tunnels.insert_route(&remote, &socket).await;
        let scope = crate::dto::DeckScope::resolve(Some(&deck_wire_id(&remote)))
            .expect("the remote row is observed");

        let (outcome, ()) = tokio::join!(reconnect_and_snapshot(&scope, &state), async {
            accepted_rx.await.expect("the handshake reached the daemon");
            crate::dto::apply_settings_selection(&crate::settings::DesktopSettings::default());
            let _ = release_tx.send(());
        });
        let _ = daemon.await;

        let refusal =
            outcome.expect_err("a deck that left the fleet is not reported as reconnected");
        assert!(refusal.contains("left the fleet"), "{refusal}");
        assert_eq!(
            state.daemon.held().await,
            0,
            "the link the handshake re-opened must not stay held for a deck nothing observes"
        );
        assert_eq!(state.tunnels.held().await, 0, "nor its transport");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Scenario: the control for the test above. Reconnect is pressed on one
    /// remote deck, and while its handshake is held a settings save drops a
    /// DIFFERENT deck. The reconnected deck is still in the fleet, so it reports
    /// Connected and keeps its fresh link and its transport (PR #2322 review).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_reconnect_survives_another_deck_leaving_the_fleet_meanwhile() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let (dir, socket) = scratch_socket("issue-1994-stays");
        let listener = bind_trusted(&socket);
        let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let daemon = tokio::spawn(async move {
            use dot_agent_deck::daemon_protocol::{KIND_RESP, read_frame, write_frame};
            let (stream, _peer) = listener.accept().await.expect("accept the handshake");
            let (mut reader, mut writer) = stream.into_split();
            let _ = read_frame(&mut reader).await;
            let _ = accepted_tx.send(());
            let _ = release_rx.await;
            let encoded = serde_json::to_vec(&matching_hello()).expect("serialize the reply");
            let _ = write_frame(&mut writer, KIND_RESP, &encoded).await;
            scripted_daemon_sequence(
                listener,
                vec![AttachResponse::agent_records(vec![listed_agent(
                    "1", "pane-1",
                )])],
            )
            .await
        });

        let (smaller, remote) = all_decks_with_one_remote_row("build-box.example.com");
        let mut larger = smaller.clone();
        let other = add_remote_row(&mut larger, "laptop.example.com");
        crate::dto::apply_settings_selection(&larger);
        assert!(
            crate::dto::deck_is_observed(&other),
            "fixture: two remote decks are observed"
        );
        let state = crate::terminal::DesktopState::default();
        state.tunnels.insert_route(&remote, &socket).await;
        let scope = crate::dto::DeckScope::resolve(Some(&deck_wire_id(&remote)))
            .expect("the remote row is observed");

        let (outcome, ()) = tokio::join!(reconnect_and_snapshot(&scope, &state), async {
            accepted_rx.await.expect("the handshake reached the daemon");
            crate::dto::apply_settings_selection(&smaller);
            let _ = release_tx.send(());
        });
        let _ = daemon.await;

        assert!(
            !crate::dto::deck_is_observed(&other),
            "fixture: the other deck left"
        );
        let snapshot = outcome.expect("another deck leaving says nothing against this one");
        assert_eq!(snapshot.connection.status, ConnectionStatus::Connected);
        assert_eq!(
            state.daemon.held().await,
            1,
            "the reconnected deck keeps its fresh link"
        );
        assert_eq!(state.tunnels.held().await, 1, "and its transport");
        crate::dto::apply_settings_selection(&crate::settings::DesktopSettings::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `invalidate_all` is the whole-store form, used where the reason to
    /// distrust what is held is not specific to one deck.
    #[cfg(unix)]
    #[tokio::test]
    async fn invalidate_all_drops_every_held_link() {
        let (dir, socket) = scratch_socket("m4a-invalidate-all");
        let listener = bind_trusted(&socket);
        let daemon = tokio::spawn(scripted_daemon_sequence(
            listener,
            vec![matching_hello(), matching_hello()],
        ));

        let links = DaemonLinks::default();
        let endpoint = Endpoint::Local(LocalEndpoint::at(&socket));

        links.trusted(&endpoint).await.expect("establish");
        links.invalidate_all().await;
        links.trusted(&endpoint).await.expect("re-establish");

        assert_eq!(links.handshake_count(), 2);
        assert_eq!(daemon.await.expect("no panic"), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Scenario: a handshake for a deck is in flight — its `Hello` has reached
    /// the daemon, whose reply is held — when the deck is distrusted (a
    /// terminal on it ended). The reply then arrives as Connected. The caller
    /// gets its answer, but nothing is held for the deck afterwards, so the
    /// next ask handshakes again; without the distrust, it is held (control).
    #[cfg(unix)]
    #[tokio::test]
    async fn an_in_flight_handshake_holds_nothing_once_its_deck_is_distrusted() {
        use dot_agent_deck::daemon_protocol::{KIND_RESP, read_frame, write_frame};
        for distrust in [true, false] {
            let (dir, socket) = scratch_socket("gfix-in-flight");
            let listener = bind_trusted(&socket);
            let (arrived_tx, arrived) = tokio::sync::oneshot::channel::<()>();
            let (release, release_rx) = tokio::sync::oneshot::channel::<()>();
            let daemon = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.expect("accept the handshake");
                let (reader, writer) = stream.into_split();
                let mut reader =
                    dot_agent_deck::platform::transport::TransportReadHalf::new(reader);
                let mut writer =
                    dot_agent_deck::platform::transport::TransportWriteHalf::new(writer);
                read_frame(&mut reader)
                    .await
                    .expect("read the Hello")
                    .expect("a Hello frame");
                let _ = arrived_tx.send(());
                let _ = release_rx.await;
                write_frame(
                    &mut writer,
                    KIND_RESP,
                    &serde_json::to_vec(&matching_hello()).expect("encode"),
                )
                .await
                .expect("answer the Hello");
            });
            let links = Arc::new(DaemonLinks::default());
            let endpoint = Endpoint::Local(LocalEndpoint::at(&socket));
            let asking = tokio::spawn({
                let links = Arc::clone(&links);
                let endpoint = endpoint.clone();
                async move { links.trusted(&endpoint).await.map(|_| ()) }
            });
            arrived.await.expect("the Hello reached the daemon");
            if distrust {
                links.invalidate(&endpoint).await;
            }
            let _ = release.send(());
            asking
                .await
                .expect("no panic")
                .expect("the in-flight caller still gets its answer");
            daemon.await.expect("no panic");
            assert_eq!(
                links.held().await,
                usize::from(!distrust),
                "distrust={distrust}: a handshake in flight across a distrust must not hold its classification"
            );
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// A failed re-establishment must not resurrect the link it was replacing.
    ///
    /// The failure direction matters more than the success one: a store that
    /// kept the old entry when the new handshake failed would keep reporting a
    /// deck as connected after it stopped answering, which is the one outcome a
    /// held classification must never produce.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_re_establishment_leaves_nothing_held() {
        let (dir, socket) = scratch_socket("m4a-fail");
        let listener = bind_trusted(&socket);
        let daemon = tokio::spawn(scripted_daemon_sequence(listener, vec![matching_hello()]));

        let links = DaemonLinks::default();
        let endpoint = Endpoint::Local(LocalEndpoint::at(&socket));
        links.trusted(&endpoint).await.expect("establish");
        assert_eq!(daemon.await.expect("no panic"), 1);

        // The daemon is gone and so is its socket: the trust check now fails on
        // the missing inode, before anything connects.
        std::fs::remove_file(&socket).expect("remove the endpoint");
        links.invalidate(&endpoint).await;
        let err = links
            .trusted(&endpoint)
            .await
            .expect_err("a deck that is not there must not establish");
        assert!(err.contains("refusing to connect"), "{err}");

        // And the next call must still try rather than serve a stale verdict.
        let err = links
            .trusted(&endpoint)
            .await
            .expect_err("nothing may be held after a failed establishment");
        assert!(err.contains("refusing to connect"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// PRD #1487 D8: every deck's connection carries the Upgrade offer, worked
    /// out here from the version the daemon reported, so the webview never
    /// compares versions. An older release is offered, the app's own release
    /// is current, and a daemon that reported nothing offers nothing.
    #[test]
    fn the_connection_carries_the_upgrade_offer_from_the_handshake() {
        use dot_agent_deck::daemon_upgrade::{CLIENT_VERSION, UpgradeOffer};
        let offer = |daemon_version: Option<&str>| {
            let connection = connection_from_handshake(
                &Endpoint::Local(LocalEndpoint::at("/tmp/attach.sock")),
                HandshakeInfo {
                    status: ConnectionStatus::Connected,
                    error: None,
                    error_detail: None,
                    server_protocol_version: Some(PROTOCOL_VERSION),
                    daemon_build_version: None,
                    daemon_version: daemon_version.map(str::to_string),
                    running_agent_count: Some(0),
                    build_stamp_mismatch_only: false,
                    hello_refused: false,
                    project_actions_reason: None,
                    new_agent_reason: None,
                    listing_options: false,
                    fleet_view: false,
                    cluster_deck: false,
                    wire_stop: false,
                    hook_binary_notices: Vec::new(),
                    trust_requests: Vec::new(),
                    agent_permissions: None,
                },
            );
            assert_eq!(connection.daemon_version.as_deref(), daemon_version);
            serde_json::to_value(&connection).unwrap()["upgradeOffer"].clone()
        };
        assert_eq!(offer(None)["kind"], "unknown");
        assert_eq!(offer(Some("0.1.0+unknown"))["kind"], "unknown");
        // Issue #326: a build that does not know its own version (a tagless
        // checkout, as CI's is) offers nothing either way.
        if !dot_agent_deck::version::own_version_known() {
            for daemon in ["0.0.1", CLIENT_VERSION, "999.0.0"] {
                assert_eq!(offer(Some(daemon))["kind"], "unknown", "{daemon}");
            }
            return;
        }
        assert_eq!(
            offer(Some("0.0.1")),
            serde_json::to_value(UpgradeOffer::Offered {
                from: "0.0.1".into(),
                to: CLIENT_VERSION.into(),
            })
            .unwrap()
        );
        assert_eq!(offer(Some("0.0.1"))["kind"], "offered");
        assert_eq!(offer(Some(CLIENT_VERSION))["kind"], "current");
        assert_eq!(offer(Some("999.0.0"))["kind"], "daemon-newer");
    }

    /// Issue #1637: a deck's connection carries the hook-binary notices its
    /// daemon put on the `Hello` reply, camelCased for the webview, with the
    /// daemon's remedy verbatim. A refused handshake carries none.
    #[test]
    fn the_connection_carries_the_hook_binary_notices_from_the_handshake() {
        use dot_agent_deck::daemon_protocol::{HookBinaryNotice, HookBinaryReason};
        let notice = HookBinaryNotice {
            binary: "/opt/homebrew/bin/dot-agent-deck".into(),
            agents: vec!["Claude Code".into()],
            version: Some("0.45.1".into()),
            daemon_version: "0.46.0".into(),
            reason: HookBinaryReason::Older,
            remedy: "Run:".into(),
            command: Some("brew upgrade dot-agent-deck".into()),
        };
        let mut response = AttachResponse::hello(PROTOCOL_VERSION).with_capabilities();
        response.build_version = Some(dot_agent_deck::build_id::local_build_id());
        response.hook_binary_notices = Some(vec![notice]);
        let handshake =
            classify_handshake_for_test(&response, &dot_agent_deck::build_id::local_build_id());
        let connection = connection_from_handshake(
            &Endpoint::Local(LocalEndpoint::at("/tmp/attach.sock")),
            handshake,
        );
        let wire = serde_json::to_value(&connection).unwrap();
        let notices = wire["hookBinaryNotices"].as_array().expect("on the wire");
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0]["binary"], "/opt/homebrew/bin/dot-agent-deck");
        assert_eq!(notices[0]["agents"][0], "Claude Code");
        assert_eq!(notices[0]["version"], "0.45.1");
        assert_eq!(notices[0]["daemonVersion"], "0.46.0");
        assert_eq!(notices[0]["reason"], "older");
        assert_eq!(notices[0]["remedy"], "Run:");
        assert_eq!(notices[0]["command"], "brew upgrade dot-agent-deck");

        let mut refused = response.clone();
        refused.ok = false;
        refused.error = Some("no".into());
        let handshake =
            classify_handshake_for_test(&refused, &dot_agent_deck::build_id::local_build_id());
        assert!(handshake.hook_binary_notices.is_empty());

        let mut silent = response;
        silent.hook_binary_notices = None;
        let connection = connection_from_handshake(
            &Endpoint::Local(LocalEndpoint::at("/tmp/attach.sock")),
            classify_handshake_for_test(&silent, &dot_agent_deck::build_id::local_build_id()),
        );
        assert!(
            serde_json::to_value(&connection)
                .unwrap()
                .get("hookBinaryNotices")
                .is_none(),
            "omitted when the daemon reports none"
        );
    }

    /// Issue #2330. Scenario: a daemon advertising `trust-requests` lists one
    /// pending approval request on its `Hello` reply, with a bidi override in
    /// what asked and in the config directory. The deck's connection carries
    /// it camelCased for the webview, the label escaped and the directory and
    /// name verbatim, since the webview sends them back to open the review;
    /// a request whose
    /// digest is not hex is dropped; a refused handshake, and a daemon that
    /// does not advertise the capability, carry none, and an empty list is
    /// omitted from the wire.
    #[test]
    fn the_connection_carries_the_trust_requests_from_the_handshake() {
        use dot_agent_deck::daemon_protocol::{TrustRequest, TrustRequestList};
        let request = |id: u64, digest: &str| TrustRequest {
            id,
            project: "/srv/demo".into(),
            config_dir: "/srv/demo\u{202e}wt".into(),
            orchestration: "team".into(),
            digest: digest.into(),
            asked_by: "dispatch \u{202e}evil".into(),
            from_repository: false,
        };
        let mut response = AttachResponse::hello(PROTOCOL_VERSION).with_capabilities();
        response.build_version = Some(dot_agent_deck::build_id::local_build_id());
        response.trust_requests = Some(TrustRequestList {
            revision: 3,
            requests: vec![request(7, "ab12"), request(8, "not a digest")],
        });
        let local = || Endpoint::Local(LocalEndpoint::at("/tmp/attach.sock"));
        let build = dot_agent_deck::build_id::local_build_id();
        let connection =
            connection_from_handshake(&local(), classify_handshake_for_test(&response, &build));
        let wire = serde_json::to_value(&connection).unwrap();
        let requests = wire["trustRequests"].as_array().expect("on the wire");
        assert_eq!(requests.len(), 1, "the request with no digest is dropped");
        assert_eq!(requests[0]["id"], 7);
        assert_eq!(requests[0]["project"], "/srv/demo");
        assert_eq!(
            requests[0]["configDir"], "/srv/demo\u{202e}wt",
            "an identifier, sent back verbatim"
        );
        assert_eq!(requests[0]["orchestration"], "team");
        assert_eq!(requests[0]["digest"], "ab12");
        let asked_by = requests[0]["askedBy"].as_str().unwrap();
        assert!(asked_by.starts_with("dispatch "), "{asked_by}");
        assert!(!asked_by.contains('\u{202e}'), "escaped: {asked_by}");

        let mut refused = response.clone();
        refused.ok = false;
        refused.error = Some("no".into());
        assert!(
            classify_handshake_for_test(&refused, &build)
                .trust_requests
                .is_empty()
        );

        let mut older = response.clone();
        older.capabilities = Some(
            dot_agent_deck::daemon_protocol::DAEMON_CAPABILITIES
                .iter()
                .filter(|cap| **cap != dot_agent_deck::daemon_protocol::CAP_TRUST_REQUESTS)
                .map(|cap| cap.to_string())
                .collect(),
        );
        assert!(
            classify_handshake_for_test(&older, &build)
                .trust_requests
                .is_empty(),
            "a daemon that does not advertise the capability raises none"
        );

        let mut none = response;
        none.trust_requests = Some(TrustRequestList::default());
        let connection =
            connection_from_handshake(&local(), classify_handshake_for_test(&none, &build));
        assert!(
            serde_json::to_value(&connection)
                .unwrap()
                .get("trustRequests")
                .is_none(),
            "omitted when nothing is pending"
        );
    }

    /// The revalidation backstop, at the predicate rather than through a
    /// five-second sleep. A link is fresh the instant it is taken and stale once
    /// [`HANDSHAKE_REVALIDATE_INTERVAL`] has passed, so a held classification is
    /// bounded in age even if every explicit invalidation site were removed.
    #[test]
    fn a_held_handshake_goes_stale_after_the_revalidate_interval() {
        let link = TrustedDaemon {
            client: Arc::new(DaemonClient::new("/tmp/attach.sock".into())),
            connection: connection_from_handshake(
                &Endpoint::Local(LocalEndpoint::at("/tmp/attach.sock")),
                HandshakeInfo {
                    status: ConnectionStatus::Connected,
                    error: None,
                    error_detail: None,
                    server_protocol_version: Some(PROTOCOL_VERSION),
                    daemon_build_version: None,
                    daemon_version: None,
                    running_agent_count: Some(0),
                    build_stamp_mismatch_only: false,
                    hello_refused: false,
                    project_actions_reason: None,
                    new_agent_reason: None,
                    listing_options: false,
                    fleet_view: false,
                    cluster_deck: false,
                    wire_stop: false,
                    hook_binary_notices: Vec::new(),
                    trust_requests: Vec::new(),
                    agent_permissions: None,
                },
            ),
            _transport: tokio::runtime::Runtime::new()
                .expect("a runtime for the lease")
                .block_on(
                    EndpointTunnels::default()
                        .acquire(&Endpoint::Local(LocalEndpoint::at("/tmp/attach.sock"))),
                )
                .expect("a local lease needs no transport to establish"),
            established: Instant::now(),
        };
        let taken = link.established;

        assert!(link.is_fresh(taken), "fresh the instant it is taken");
        assert!(
            link.is_fresh(taken + HANDSHAKE_REVALIDATE_INTERVAL - Duration::from_millis(1)),
            "still fresh a millisecond before the interval elapses"
        );
        assert!(
            !link.is_fresh(taken + HANDSHAKE_REVALIDATE_INTERVAL),
            "stale once the interval has elapsed — the bound is what makes a \
             held classification defensible without trusting every invalidation site"
        );
        assert!(!link.is_fresh(taken + Duration::from_secs(60)));
    }

    /// The one user-visible number the handshake carries stays fresh, which is
    /// what keeps M4(a) inside the PRD's "M1–M4 change no user-visible
    /// behaviour" property.
    ///
    /// `running_agent_count` feeds the Stop-daemon confirmation's "the daemon
    /// reports N live agents" line, so a value held for up to five seconds would
    /// be a real regression. `get_snapshot` reads it off the `ListAgents` reply
    /// instead — the same `registry.agent_records()` the daemon answers `Hello`
    /// from, only taken later. Here the handshake claims 7 and the listing
    /// carries 2; the snapshot must say 2.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_snapshots_agent_count_comes_from_the_listing_not_the_held_handshake() {
        let (dir, socket) = scratch_socket("m4a-count");
        let listener = bind_trusted(&socket);
        let mut stale_hello = matching_hello();
        stale_hello.running_agents = Some(RunningAgentsSummary {
            count: 7,
            names: vec!["ghost".into(); 7],
            forecast: Vec::new(),
            ids: Vec::new(),
        });
        let listing = AttachResponse::agent_records(vec![
            listed_agent("agent-a", "pane-a"),
            listed_agent("agent-b", "pane-b"),
        ]);
        let daemon = tokio::spawn(scripted_daemon_sequence(
            listener,
            vec![stale_hello, listing],
        ));

        let links = DaemonLinks::default();
        let snapshot = snapshot_of(&Endpoint::Local(LocalEndpoint::at(&socket)), &links).await;

        assert_eq!(snapshot.connection.status, ConnectionStatus::Connected);
        assert_eq!(snapshot.agents.len(), 2);
        assert_eq!(
            snapshot.connection.running_agent_count,
            Some(2),
            "the count must come from the listing that was just fetched, not \
             from the handshake that may be up to five seconds old"
        );
        assert_eq!(daemon.await.expect("no panic"), 2);
        let _ = std::fs::remove_dir_all(dir);
    }
    /// **The milestone's measurement, taken as a test so it also guards the
    /// property.**
    ///
    /// Ten refreshes through the real snapshot path against a daemon that
    /// counts connections and sorts them by request kind. Before M4(a) this was
    /// `hello` + `list_agents` every time — **20 connections, 2.0 per refresh**,
    /// which is the row in PRD #741's baseline table. Held, it is **11
    /// connections, 1.1 per refresh**: one handshake for the ten, and the
    /// listing that is the refresh itself.
    ///
    /// Ten fits inside [`HANDSHAKE_REVALIDATE_INTERVAL`] by a wide margin, so
    /// the single handshake is the establishment and not a revalidation. At the
    /// watcher's sustained 6.667 refreshes/second the backstop adds 0.2
    /// handshakes/second, i.e. 1.03 connections per refresh rather than 1.0 —
    /// stated here because a figure that ignored the revalidation would not be
    /// comparable to the baseline it is quoted against.
    ///
    /// PRD #1666 part 2: each listing connection now opens with the gate's own
    /// `Hello` and carries the listing as its follow-on — a second exchange on
    /// the same connection, so the connection count stands, and `hellos` below
    /// counts only the handshakes that classify the deck.
    ///
    /// What this does NOT claim is that the listing connection could also have
    /// been held. It could not: the daemon's `handle_connection` answers exactly
    /// one request per connection and then returns, so 1.0 is the floor a client
    /// can reach on its own.
    #[cfg(unix)]
    #[tokio::test]
    async fn ten_refreshes_cost_one_handshake_and_ten_listings() {
        const REFRESHES: usize = 10;

        let (dir, socket) = scratch_socket("m4a-measure");
        let listener = bind_trusted(&socket);
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();

        let daemon = tokio::spawn(async move {
            let (mut hellos, mut listings) = (0usize, 0usize);
            loop {
                tokio::select! {
                    _ = &mut stop_rx => return (hellos, listings),
                    accepted = listener.accept() => {
                        let (stream, _peer) = accepted.expect("accept one client");
                        let (mut rd, mut wr) = stream.into_split();
                        let reply = |request| match request {
                            AttachRequest::ListAgents => {
                                listings += 1;
                                AttachResponse::agent_records(vec![listed_agent("a", "pane-a")])
                            }
                            other => panic!("the snapshot path sent an unexpected request: {other:?}"),
                        };
                        if serve_gated_or_hello(&mut rd, &mut wr, reply).await {
                            hellos += 1;
                        }
                    }
                }
            }
        });

        let links = DaemonLinks::default();
        let endpoint = Endpoint::Local(LocalEndpoint::at(&socket));
        for refresh in 0..REFRESHES {
            let snapshot = snapshot_of(&endpoint, &links).await;
            assert_eq!(
                snapshot.connection.status,
                ConnectionStatus::Connected,
                "refresh {refresh} must be connected"
            );
            assert_eq!(snapshot.agents.len(), 1);
        }
        let _ = stop_tx.send(());
        let (hellos, listings) = daemon.await.expect("the scripted daemon must not panic");

        assert_eq!(
            listings, REFRESHES,
            "every refresh still fetches the agent list — holding the LISTING is \
             M4(b)'s incremental work, not this milestone's"
        );
        assert_eq!(
            hellos, 1,
            "the handshake must be paid ONCE for the whole run, not once per refresh"
        );
        assert_eq!(
            hellos + listings,
            REFRESHES + 1,
            "{REFRESHES} refreshes must cost {} connections, not {}",
            REFRESHES + 1,
            REFRESHES * 2
        );
        let _ = std::fs::remove_dir_all(dir);
    }
    /// A scripted daemon that answers `Hello` and `ListAgents` for as long as it
    /// is asked to, counting each.
    ///
    /// Unlike `scripted_daemon_sequence` it is not told in advance how many
    /// connections to expect, because the whole point of the M4(b) tests is that
    /// the number is no longer one per refresh.
    ///
    /// `hellos` counts the handshakes that classify the deck. A listing must
    /// arrive as the follow-on of the gate's `Hello { follow_on: true }` on its
    /// own connection (PRD #1666 part 2), and a listing sent on an unchecked
    /// connection panics the daemon, so every test using it also pins that the
    /// snapshot's listing is gated.
    #[cfg(unix)]
    async fn counting_daemon(
        listener: tokio::net::UnixListener,
        records: Vec<dot_agent_deck::daemon_client::AgentRecord>,
        mut stop: tokio::sync::oneshot::Receiver<()>,
    ) -> (usize, usize) {
        let (mut hellos, mut listings) = (0usize, 0usize);
        loop {
            tokio::select! {
                _ = &mut stop => return (hellos, listings),
                accepted = listener.accept() => {
                    let (stream, _peer) = accepted.expect("accept one client");
                    let (mut rd, mut wr) = stream.into_split();
                    let reply = |request| match request {
                        AttachRequest::ListAgents => {
                            listings += 1;
                            AttachResponse::agent_records(records.clone())
                        }
                        other => panic!("the snapshot path sent an unexpected request: {other:?}"),
                    };
                    if serve_gated_or_hello(&mut rd, &mut wr, reply).await {
                        hellos += 1;
                    }
                }
            }
        }
    }

    /// One connection of a counting daemon: a `Hello` that is not a gate's is
    /// answered with [`matching_hello`] and returns `true`; a gate's
    /// `Hello { follow_on: true }` is answered with it plus `hello-follow-on`,
    /// and the request after it with `reply`. Any other first frame is a
    /// request sent without the gate's check, and panics.
    #[cfg(unix)]
    async fn serve_gated_or_hello(
        rd: &mut tokio::net::unix::OwnedReadHalf,
        wr: &mut tokio::net::unix::OwnedWriteHalf,
        reply: impl FnOnce(AttachRequest) -> AttachResponse,
    ) -> bool {
        use dot_agent_deck::daemon_protocol::{KIND_REQ, KIND_RESP, read_frame, write_frame};
        async fn request(rd: &mut tokio::net::unix::OwnedReadHalf) -> AttachRequest {
            let (kind, payload) = read_frame(rd)
                .await
                .expect("read the request frame")
                .expect("the client sent a frame");
            assert_eq!(kind, KIND_REQ);
            serde_json::from_slice(&payload).expect("decode the request")
        }
        async fn answer(wr: &mut tokio::net::unix::OwnedWriteHalf, reply: &AttachResponse) {
            let encoded = serde_json::to_vec(reply).expect("serialize the reply");
            write_frame(wr, KIND_RESP, &encoded)
                .await
                .expect("answer the client");
        }
        match request(rd).await {
            AttachRequest::Hello {
                follow_on: false, ..
            } => {
                answer(wr, &matching_hello()).await;
                true
            }
            AttachRequest::Hello { .. } => {
                answer(wr, &with_follow_on(matching_hello())).await;
                let followed = request(rd).await;
                answer(wr, &reply(followed)).await;
                false
            }
            other => panic!(
                "a request reached the daemon on a connection the gate never checked: {other:?}"
            ),
        }
    }

    /// One `ToolStart` for the agent the fixtures list.
    #[cfg(unix)]
    fn fixture_tool_event(n: usize) -> dot_agent_deck::event::BroadcastMsg {
        use dot_agent_deck::event::{AgentEvent, AgentType, BroadcastMsg, EventType};
        BroadcastMsg::Event(AgentEvent {
            session_id: "pane-a-session".into(),
            agent_type: AgentType::ClaudeCode,
            event_type: EventType::ToolStart,
            tool_name: Some(format!("Tool{n}")),
            tool_detail: None,
            cwd: None,
            timestamp: chrono::Utc::now(),
            user_prompt: None,
            metadata: std::collections::HashMap::new(),
            pane_id: Some("pane-a".into()),
            agent_id: Some("a".into()),
            agent_version: None,
            schema_version: None,
            live_target: None,
            background: None,
            background_revision: None,
        })
    }

    /// **The M4(b) measurement, taken as a test so it also guards the property.**
    ///
    /// Ten refreshes, each driven by a folded daemon event exactly as the
    /// watcher drives them, cost **one** handshake and **one** listing — two
    /// connections for the whole run. The same ten cost 11 at M4(a) and 20
    /// before it.
    ///
    /// The scripted daemon counts; it is not told how many connections to
    /// expect, so a regression that re-fetches shows up as a number rather than
    /// as a hang.
    #[cfg(unix)]
    #[tokio::test]
    async fn ten_folded_refreshes_cost_one_handshake_and_one_listing() {
        const REFRESHES: usize = 10;

        let (dir, socket) = scratch_socket("m4b-measure");
        let listener = bind_trusted(&socket);
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let daemon = tokio::spawn(counting_daemon(
            listener,
            vec![listed_agent("a", "pane-a")],
            stop_rx,
        ));

        let links = DaemonLinks::default();
        let endpoint = Endpoint::Local(LocalEndpoint::at(&socket));
        let mut view = AgentView::default();

        for refresh in 0..REFRESHES {
            let snapshot = snapshot_with(&endpoint, &links, Some(&mut view)).await;
            assert_eq!(
                snapshot.connection.status,
                ConnectionStatus::Connected,
                "refresh {refresh} must be connected"
            );
            assert_eq!(snapshot.agents.len(), 1);
            if refresh > 0 {
                assert_eq!(
                    snapshot.agents[0].status, "working",
                    "refresh {refresh} must render the FOLDED status, or the cache is saving connections by showing nothing"
                );
            }
            // The watcher's order: an event arrives, is folded, and THEN the
            // refresh runs. The first refresh is the one with nothing folded
            // yet, which is exactly why it is the one that fetches.
            view.apply(&fixture_tool_event(refresh));
        }

        let _ = stop_tx.send(());
        let (hellos, listings) = daemon.await.expect("the scripted daemon must not panic");

        assert_eq!(hellos, 1, "the handshake is still paid once for the run");
        assert_eq!(
            listings, 1,
            "only the FIRST refresh may fetch — the other nine are served from              the fold"
        );
        assert_eq!(
            hellos + listings,
            2,
            "{REFRESHES} refreshes must cost 2 connections, not {} (M4(a)) and              not {} (baseline)",
            REFRESHES + 1,
            REFRESHES * 2
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A `SessionStart` names an agent whose `display_name`, `tab_membership`,
    /// `rows`/`cols` and `spawned_at_ms` are registry facts no event carries, so
    /// it must cost a fetch **at once** rather than waiting for the floor.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_session_start_spends_a_connection_to_complete_the_new_row() {
        use dot_agent_deck::event::{AgentEvent, AgentType, BroadcastMsg, EventType};

        let (dir, socket) = scratch_socket("m4b-gap1");
        let listener = bind_trusted(&socket);
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let daemon = tokio::spawn(counting_daemon(
            listener,
            vec![listed_agent("a", "pane-a")],
            stop_rx,
        ));

        let links = DaemonLinks::default();
        let endpoint = Endpoint::Local(LocalEndpoint::at(&socket));
        let mut view = AgentView::default();

        let _ = snapshot_with(&endpoint, &links, Some(&mut view)).await;
        // A folded tool event costs nothing...
        view.apply(&fixture_tool_event(0));
        let _ = snapshot_with(&endpoint, &links, Some(&mut view)).await;
        // ...and a SessionStart costs exactly one listing.
        view.apply(&BroadcastMsg::Event(AgentEvent {
            session_id: "pane-b-session".into(),
            agent_type: AgentType::ClaudeCode,
            event_type: EventType::SessionStart,
            tool_name: None,
            tool_detail: None,
            cwd: Some("/home/dev/project".into()),
            timestamp: chrono::Utc::now(),
            user_prompt: None,
            metadata: std::collections::HashMap::new(),
            pane_id: Some("pane-b".into()),
            agent_id: Some("b".into()),
            agent_version: None,
            schema_version: None,
            live_target: None,
            background: None,
            background_revision: None,
        }));
        let _ = snapshot_with(&endpoint, &links, Some(&mut view)).await;

        let _ = stop_tx.send(());
        let (hellos, listings) = daemon.await.expect("no panic");
        assert_eq!(hellos, 1);
        assert_eq!(
            listings, 2,
            "the first refresh and the SessionStart fetch; the folded tool event              in between must not"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A subscription that ends must not leave a confidently-wrong list on
    /// screen: the view refuses to answer, and a refresh whose fetch then FAILS
    /// reports the failure rather than re-rendering what it was holding.
    ///
    /// This is the milestone's sharpest failure mode — the event stream is now
    /// the correctness spine, so "the stream died" has to fail closed.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_dead_subscription_can_never_leave_a_confident_list_on_screen() {
        let (dir, socket) = scratch_socket("m4b-spine");
        let listener = bind_trusted(&socket);
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let daemon = tokio::spawn(counting_daemon(
            listener,
            vec![listed_agent("a", "pane-a")],
            stop_rx,
        ));

        let links = DaemonLinks::default();
        let endpoint = Endpoint::Local(LocalEndpoint::at(&socket));
        let mut view = AgentView::default();

        let first = snapshot_with(&endpoint, &links, Some(&mut view)).await;
        assert_eq!(first.agents.len(), 1, "the fixture must list one agent");

        // The stream ended. Take the daemon away at the same moment, which is
        // the realistic pairing: the process that was serving the subscription
        // is the one that just went.
        view.resubscribed();
        let _ = stop_tx.send(());
        let _ = daemon.await.expect("no panic");
        let _ = std::fs::remove_file(&socket);

        let after = snapshot_with(&endpoint, &links, Some(&mut view)).await;
        assert_ne!(
            after.connection.status,
            ConnectionStatus::Connected,
            "a failed re-fetch must report the failure"
        );
        assert!(
            after.agents.is_empty(),
            "the stale list must not be re-rendered as though it were current"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// On the cached path the banner's agent count and the rendered rows come
    /// from the same list, so they can be up to a reconciliation interval old
    /// TOGETHER but can never disagree with each other.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_cached_count_and_the_cached_rows_always_agree() {
        let (dir, socket) = scratch_socket("m4b-count");
        let listener = bind_trusted(&socket);
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let daemon = tokio::spawn(counting_daemon(
            listener,
            vec![listed_agent("a", "pane-a"), listed_agent("b", "pane-b")],
            stop_rx,
        ));

        let links = DaemonLinks::default();
        let endpoint = Endpoint::Local(LocalEndpoint::at(&socket));
        let mut view = AgentView::default();

        for _ in 0..3 {
            view.apply(&fixture_tool_event(0));
            let snapshot = snapshot_with(&endpoint, &links, Some(&mut view)).await;
            assert_eq!(
                snapshot.connection.running_agent_count,
                Some(snapshot.agents.len()),
                "the count the Stop-daemon confirmation shows must describe the                  rows the deck shows"
            );
            assert_eq!(snapshot.agents.len(), 2);
        }

        let _ = stop_tx.send(());
        let (_, listings) = daemon.await.expect("no panic");
        assert_eq!(listings, 1, "three refreshes, one listing");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Passing no view is the unchanged path, and every caller but the watcher
    /// takes it: three refreshes, three listings, exactly as M4(a) left them.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_caller_with_no_view_still_fetches_every_time() {
        let (dir, socket) = scratch_socket("m4b-noview");
        let listener = bind_trusted(&socket);
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let daemon = tokio::spawn(counting_daemon(
            listener,
            vec![listed_agent("a", "pane-a")],
            stop_rx,
        ));

        let links = DaemonLinks::default();
        let endpoint = Endpoint::Local(LocalEndpoint::at(&socket));
        for _ in 0..3 {
            let snapshot = snapshot_of(&endpoint, &links).await;
            assert_eq!(snapshot.agents.len(), 1);
        }

        let _ = stop_tx.send(());
        let (hellos, listings) = daemon.await.expect("no panic");
        assert_eq!(hellos, 1);
        assert_eq!(
            listings, 3,
            "`desktop_get_snapshot`, `bootstrap` and every action's              `refresh_and_emit` must be as fresh as they were at M4(a)"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The refusal paths are deliberately NOT held, so a daemon that is
    /// answering but incompatible is re-classified on every call exactly as it
    /// was before M4(a).
    ///
    /// This is the one user-visible thing a held classification could have
    /// broken. On that path the snapshot's `running_agent_count` comes from the
    /// handshake — there is no `ListAgents` to read it off — and the webview
    /// shows **Replace daemon** only once it reads zero. Here the daemon reports
    /// two live agents and then none; the second refresh must see the zero
    /// rather than a number held from the first.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_incompatible_daemon_is_reclassified_on_every_refresh() {
        let (dir, socket) = scratch_socket("m4a-incompat");
        let listener = bind_trusted(&socket);

        // Derived from this build's own declared breaks rather than written
        // out, so the refusal this test is about happens whatever this build's
        // list holds — see `hello_from_a_deck_one_declared_break_behind`.
        let mut busy = hello_from_a_deck_one_declared_break_behind();
        busy.running_agents = Some(RunningAgentsSummary {
            count: 2,
            names: vec!["a".into(), "b".into()],
            forecast: Vec::new(),
            ids: Vec::new(),
        });
        let mut drained = busy.clone();
        drained.running_agents = Some(RunningAgentsSummary::default());
        let daemon = tokio::spawn(scripted_daemon_sequence(listener, vec![busy, drained]));

        let links = DaemonLinks::default();
        let endpoint = Endpoint::Local(LocalEndpoint::at(&socket));

        let first = snapshot_of(&endpoint, &links).await;
        assert_ne!(
            first.connection.status,
            ConnectionStatus::Connected,
            "the fixture must actually be refused, or this test proves nothing"
        );
        assert_eq!(first.connection.running_agent_count, Some(2));

        let second = snapshot_of(&endpoint, &links).await;
        assert_eq!(
            second.connection.running_agent_count,
            Some(0),
            "a refused classification must be taken again, not held — the \
             Replace-daemon button is gated on this number reaching zero"
        );
        assert_eq!(
            links.handshake_count(),
            2,
            "both refusals must have cost their own handshake"
        );
        assert_eq!(daemon.await.expect("no panic"), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    // -----------------------------------------------------------------------
    // PRD #742 M3 — the fleet: isolated folds, deck-stamped emits, and the
    // whole-map mutex.
    //
    // Everything above this line drives ONE deck, which is what the desktop has
    // always had. These drive two at once, which is the milestone: #741's stale
    // fold was a SEQUENTIAL hazard (the deck the user left), and with N decks
    // the subscriptions are concurrent, so "which deck is this from" stops
    // being answerable by "there is exactly one".
    // -----------------------------------------------------------------------

    /// One `ToolStart` naming a specific deck's agent, so a fold can be traced
    /// back to the deck that broadcast it.
    #[cfg(unix)]
    fn tool_event_for(
        pane_id: &str,
        agent_id: &str,
        tool: &str,
    ) -> dot_agent_deck::event::BroadcastMsg {
        use dot_agent_deck::event::{AgentEvent, AgentType, BroadcastMsg, EventType};
        BroadcastMsg::Event(AgentEvent {
            session_id: format!("{pane_id}-session"),
            agent_type: AgentType::ClaudeCode,
            event_type: EventType::ToolStart,
            tool_name: Some(tool.to_string()),
            tool_detail: None,
            cwd: None,
            timestamp: chrono::Utc::now(),
            user_prompt: None,
            metadata: std::collections::HashMap::new(),
            pane_id: Some(pane_id.into()),
            agent_id: Some(agent_id.into()),
            agent_version: None,
            schema_version: None,
            live_target: None,
            background: None,
            background_revision: None,
        })
    }

    /// The active tool the snapshot shows for `id`, or `None` if that agent is
    /// not in it at all.
    #[cfg(unix)]
    fn active_tool_of(snapshot: &DesktopSnapshot, id: &str) -> Option<String> {
        snapshot
            .agents
            .iter()
            .find(|agent| agent.id == id)
            .and_then(|agent| agent.active_tool.as_ref())
            .map(|tool| tool.name.clone())
    }

    /// **Test-plan item 8, and the headline of the milestone.** Scenario: two
    /// decks are observed and answered concurrently, each running its own agent,
    /// and deck A broadcasts a `ToolStart` for A's agent. Deck A's snapshot must
    /// show that agent working and must be labelled with deck A's own address;
    /// deck B's snapshot must show only B's agent, untouched by A's broadcast,
    /// and must be labelled with B's address.
    ///
    /// This is the N-deck generalisation of the bug PRD #741 already shipped and
    /// fixed once: its watcher went on folding the previous deck's broadcasts
    /// into the view answering the new deck's snapshots and re-emitting them
    /// under the new deck's name. #741's fix handled a sequential selection
    /// change; here both subscriptions are live at the same time, which is
    /// strictly harder because `BroadcastMsg` carries no deck id.
    ///
    /// **Asserted on the end state rather than on the routing.** Nothing here
    /// says how many watcher tasks there are or where a view lives — only that a
    /// snapshot answered FOR a deck carries that deck's agents and that deck's
    /// identity. Every emit goes through this function, so a merged watcher that
    /// mislabelled would fail here whatever its task topology.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_fold_for_one_deck_never_reaches_another_decks_snapshot() {
        let (dir_a, socket_a) = scratch_socket("m3-fold-a");
        let (dir_b, socket_b) = scratch_socket("m3-fold-b");
        let listener_a = bind_trusted(&socket_a);
        let listener_b = bind_trusted(&socket_b);
        let (stop_a, stop_a_rx) = tokio::sync::oneshot::channel::<()>();
        let (stop_b, stop_b_rx) = tokio::sync::oneshot::channel::<()>();
        let daemon_a = tokio::spawn(counting_daemon(
            listener_a,
            vec![listed_agent("agent-a", "pane-a")],
            stop_a_rx,
        ));
        let daemon_b = tokio::spawn(counting_daemon(
            listener_b,
            vec![listed_agent("agent-b", "pane-b")],
            stop_b_rx,
        ));

        let links = DaemonLinks::default();
        let deck_a = Endpoint::Local(LocalEndpoint::at(&socket_a));
        let deck_b = Endpoint::Local(LocalEndpoint::at(&socket_b));
        let mut view_a = AgentView::default();
        let mut view_b = AgentView::default();

        // Both decks answered at once, which is the fleet's shape rather than
        // the selection change #741 fixed.
        let (first_a, first_b) = tokio::join!(
            snapshot_with(&deck_a, &links, Some(&mut view_a)),
            snapshot_with(&deck_b, &links, Some(&mut view_b)),
        );
        assert_eq!(first_a.connection.status, ConnectionStatus::Connected);
        assert_eq!(first_b.connection.status, ConnectionStatus::Connected);

        // Deck A broadcasts. Nothing about the message says which deck it came
        // from, which is exactly why the isolation has to be structural.
        view_a.apply(&tool_event_for("pane-a", "agent-a", "Bash"));

        let (second_a, second_b) = tokio::join!(
            snapshot_with(&deck_a, &links, Some(&mut view_a)),
            snapshot_with(&deck_b, &links, Some(&mut view_b)),
        );

        let _ = stop_a.send(());
        let _ = stop_b.send(());
        daemon_a.abort();
        daemon_b.abort();

        // The fold reached the deck that broadcast it...
        assert_eq!(
            active_tool_of(&second_a, "agent-a"),
            Some("Bash".to_string()),
            "the broadcasting deck's own snapshot must show its agent working"
        );
        // ...and only that deck.
        assert_eq!(
            second_b
                .agents
                .iter()
                .map(|a| a.id.as_str())
                .collect::<Vec<_>>(),
            vec!["agent-b"],
            "the other deck's snapshot must carry only its own agents"
        );
        assert_eq!(
            active_tool_of(&second_b, "agent-b"),
            None,
            "one deck's broadcast must not move another deck's agent"
        );

        // And each snapshot is LABELLED with the deck it was answered for. The
        // frontend derives `daemonId` from `connection.socketPath`
        // (`desktop/src/lib/bridge.ts`), so this string is the deck identity as
        // far as every screen is concerned.
        assert_eq!(
            second_a.connection.socket_path,
            deck_a.describe(),
            "a snapshot answered for deck A must name deck A"
        );
        assert_eq!(
            second_b.connection.socket_path,
            deck_b.describe(),
            "a snapshot answered for deck B must name deck B"
        );

        let _ = std::fs::remove_dir_all(dir_a);
        let _ = std::fs::remove_dir_all(dir_b);
    }

    /// **Test-plan item 9.** Scenario: two observed decks are each running an
    /// agent that reports the SAME registry id, and both are snapshotted. The
    /// two snapshots must carry different deck identities, so the frontend's
    /// `(daemonId, agentId)` composite key still tells the two agents apart.
    ///
    /// This is the failure that looks right on screen, which is why it needs a
    /// test rather than review. `AgentOverview.tsx` keys agents by
    /// `(daemonId, agentId)`; the DTO carries exactly ONE `connection`. So a
    /// merge that emits N decks' agents under one identity does not render an
    /// error — it renders one fleet where there were two, and a later action on
    /// such a row sends one deck's agent id to the other deck.
    ///
    /// **PRD #742 M5 moved `daemonId` off `connection.socketPath` and onto
    /// `connection.deckId`, and the assertions below follow it.** Two LOCAL
    /// decks differ in their describe string, so this pair was separable either
    /// way; what was not is two REMOTE rows differing only in socket path,
    /// identity file or jump host — `dto::tests::the_snapshot_fleet_is_the_observed_set_selected_first`
    /// is where that pair is pinned, because it needs a settings document
    /// rather than a listening socket.
    #[cfg(unix)]
    #[tokio::test]
    async fn two_decks_running_the_same_agent_id_never_share_one_deck_identity() {
        let (dir_a, socket_a) = scratch_socket("m3-ident-a");
        let (dir_b, socket_b) = scratch_socket("m3-ident-b");
        let listener_a = bind_trusted(&socket_a);
        let listener_b = bind_trusted(&socket_b);
        // The same id on both decks: a bare-id key collides, and only the deck
        // half of the composite key can separate them.
        let daemon_a = tokio::spawn(scripted_daemon_sequence(
            listener_a,
            vec![
                matching_hello(),
                AttachResponse::agent_records(vec![listed_agent("1", "pane-1")]),
            ],
        ));
        let daemon_b = tokio::spawn(scripted_daemon_sequence(
            listener_b,
            vec![
                matching_hello(),
                AttachResponse::agent_records(vec![listed_agent("1", "pane-1")]),
            ],
        ));

        let links = DaemonLinks::default();
        let deck_a = Endpoint::Local(LocalEndpoint::at(&socket_a));
        let deck_b = Endpoint::Local(LocalEndpoint::at(&socket_b));

        let (snapshot_a, snapshot_b) =
            tokio::join!(snapshot_of(&deck_a, &links), snapshot_of(&deck_b, &links),);

        daemon_a.abort();
        daemon_b.abort();

        assert_eq!(snapshot_a.connection.status, ConnectionStatus::Connected);
        assert_eq!(snapshot_b.connection.status, ConnectionStatus::Connected);
        assert_eq!(snapshot_a.agents.len(), 1);
        assert_eq!(snapshot_b.agents.len(), 1);
        assert_eq!(
            snapshot_a.agents[0].id, snapshot_b.agents[0].id,
            "the fixture must really put the same agent id on both decks, or \
             this test proves nothing"
        );

        assert_ne!(
            snapshot_a.connection.deck_id, snapshot_b.connection.deck_id,
            "two decks must never be emitted under one identity — the composite \
             key collapses and two fleets render as one"
        );
        assert_eq!(snapshot_a.connection.deck_id, deck_wire_id(&deck_a));
        assert_eq!(snapshot_b.connection.deck_id, deck_wire_id(&deck_b));
        assert_ne!(
            snapshot_a.connection.socket_path, snapshot_b.connection.socket_path,
            "and the LABEL beside it still names each deck for a reader"
        );
        assert_eq!(snapshot_a.connection.socket_path, deck_a.describe());
        assert_eq!(snapshot_b.connection.socket_path, deck_b.describe());

        let _ = std::fs::remove_dir_all(dir_a);
        let _ = std::fs::remove_dir_all(dir_b);
    }

    /// A deck that accepts a handshake and then never answers it.
    ///
    /// A **deterministic** stall the test controls rather than a real connect
    /// timeout waited out: [`hello`] has no deadline of its own, so a daemon
    /// that reads the request frame and does not reply parks the caller inside
    /// `establish()` for exactly as long as the test wants it there. Signals
    /// `accepted` once it is holding the connection and holds it until `release`
    /// fires — the write half is kept bound rather than dropped, because
    /// dropping it shuts the socket down and the client would see EOF instead of
    /// a stall.
    #[cfg(unix)]
    async fn unresponsive_daemon(
        listener: tokio::net::UnixListener,
        accepted: tokio::sync::oneshot::Sender<()>,
        release: tokio::sync::oneshot::Receiver<()>,
    ) {
        use dot_agent_deck::daemon_protocol::read_frame;
        let (stream, _peer) = listener.accept().await.expect("accept one client");
        let (mut reader, _writer) = stream.into_split();
        let _ = read_frame(&mut reader).await;
        let _ = accepted.send(());
        let _ = release.await;
    }

    /// A deck that accepts a handshake, stalls until `release`, and then answers
    /// it properly.
    ///
    /// [`unresponsive_daemon`]'s sibling, and the difference is the whole of
    /// what PRD #742 M8's F1 needs: that one parks a caller inside `establish()`
    /// forever, which proves another deck is not queued behind it; this one
    /// parks a caller and then lets it **succeed**, so the test can act on the
    /// map while an establishment is in flight and then watch what that
    /// establishment does with its result.
    #[cfg(unix)]
    async fn stalled_then_answering_daemon(
        listener: tokio::net::UnixListener,
        accepted: tokio::sync::oneshot::Sender<()>,
        release: tokio::sync::oneshot::Receiver<()>,
    ) {
        use dot_agent_deck::daemon_protocol::{KIND_RESP, read_frame, write_frame};
        let (stream, _peer) = listener.accept().await.expect("accept one client");
        let (mut reader, mut writer) = stream.into_split();
        let _ = read_frame(&mut reader).await;
        let _ = accepted.send(());
        let _ = release.await;
        let encoded = serde_json::to_vec(&matching_hello()).expect("serialize the reply");
        let _ = write_frame(&mut writer, KIND_RESP, &encoded).await;
    }

    /// **PRD #742 M8's F1, reached end to end rather than at a seam.**
    /// Scenario: a refresh is mid-handshake against deck `D` when the user
    /// changes the selection. `retarget_selection`'s `invalidate_all()` runs
    /// while `D`'s establishment is parked inside `hello()`; the deck then
    /// answers, and the establishment comes back with a perfectly good
    /// `Connected` link. It must hand that link to its caller and **not** put it
    /// in the map: `D` is a deck nothing observes any more, and a link held for
    /// it holds a `DaemonClient`, a captured capability set and a lease on an
    /// `ssh` child until the next settings save.
    ///
    /// Before M8 the map's own lock did this — it was held across establishment,
    /// so `invalidate_all` could not run in the middle. The per-deck gate M3
    /// replaced it with does not exclude `invalidate_all` at all, and `D` has no
    /// entry to clear while it is being established, so the clear was a no-op
    /// and the insert landed behind it.
    ///
    /// **What this proves:** the real `trusted()`, against a real socket, with
    /// the invalidation genuinely interleaved — the deck has taken the request
    /// frame (`accepted`) and has not answered it (`release` has not fired) when
    /// `invalidate_all` runs. No sleeps and no timing assumptions: both edges
    /// are `oneshot` channels the test fires itself.
    ///
    /// **What it does not prove:** the same property for
    /// `EndpointTunnels::acquire`, whose stall would have to be an `ssh` spawn.
    /// That one is pinned at its publish seam instead —
    /// `endpoint_tunnels::tests::a_transport_whose_deck_left_mid_establishment_is_not_published`.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_link_established_across_an_invalidation_is_not_published() {
        let (dir, socket) = scratch_socket("m8-strand");
        let listener = bind_trusted(&socket);
        let (accepted, accepted_rx) = tokio::sync::oneshot::channel::<()>();
        let (release, release_rx) = tokio::sync::oneshot::channel::<()>();
        let daemon = tokio::spawn(stalled_then_answering_daemon(
            listener, accepted, release_rx,
        ));

        let links = Arc::new(DaemonLinks::default());
        let deck = Endpoint::Local(LocalEndpoint::at(&socket));
        let establishing = {
            let links = Arc::clone(&links);
            let deck = deck.clone();
            tokio::spawn(async move { links.trusted(&deck).await })
        };

        accepted_rx
            .await
            .expect("the deck must have taken the handshake before the selection moves");
        // The user picked a different deck. This is the whole of what
        // `retarget_selection` does to this map, and `D` is not in it yet.
        links.invalidate_all().await;
        assert_eq!(links.held().await, 0);

        let _ = release.send(());
        let established = establishing
            .await
            .expect("the establishing task must finish")
            .expect("the deck answered, so the handshake itself succeeds");

        assert_eq!(
            established.connection().status,
            ConnectionStatus::Connected,
            "the caller still gets its answer — refusing the publish is not \
             refusing the request"
        );
        assert_eq!(
            links.held().await,
            0,
            "a link established for a deck invalidated mid-handshake must not be \
             held: nothing observes that deck, and the link holds a client, a \
             capability set and a lease on an ssh child"
        );

        let _ = daemon.await;
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The contrast the test above needs to be worth anything. Scenario: the
    /// same stalled-then-answering deck, with **no** invalidation while the
    /// handshake is out. The link must be held, so a second caller reuses it.
    ///
    /// Without this, a `trusted()` that never published anything would pass the
    /// test above.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_link_established_with_nothing_moving_under_it_is_published() {
        let (dir, socket) = scratch_socket("m8-keep");
        let listener = bind_trusted(&socket);
        let (accepted, accepted_rx) = tokio::sync::oneshot::channel::<()>();
        let (release, release_rx) = tokio::sync::oneshot::channel::<()>();
        let daemon = tokio::spawn(stalled_then_answering_daemon(
            listener, accepted, release_rx,
        ));

        let links = Arc::new(DaemonLinks::default());
        let deck = Endpoint::Local(LocalEndpoint::at(&socket));
        let establishing = {
            let links = Arc::clone(&links);
            let deck = deck.clone();
            tokio::spawn(async move { links.trusted(&deck).await })
        };

        accepted_rx.await.expect("the deck took the handshake");
        let _ = release.send(());
        let established = establishing
            .await
            .expect("the establishing task must finish")
            .expect("the deck answered");
        assert_eq!(established.connection().status, ConnectionStatus::Connected);

        assert_eq!(
            links.held().await,
            1,
            "nothing moved under this establishment, so its link is held"
        );
        assert_eq!(links.handshake_count(), 1);

        let _ = daemon.await;
        let _ = std::fs::remove_dir_all(dir);
    }

    /// **PRD #742 M14.** Scenario: a deck accepts the handshake connection and
    /// never answers it. `hello()` must give up and report that rather than
    /// waiting for a reply that is not coming.
    ///
    /// # What was unbounded, and what it cost
    ///
    /// `issue_command` is a write followed by a `read_response`, and
    /// `read_response` waits for as long as the peer keeps the socket open — so
    /// an accepting-but-silent deck was a future that never completed rather
    /// than an error any caller could observe. A deck that is simply DOWN was
    /// always fine: `connect` fails immediately.
    ///
    /// It is M14's boundedness question because a watcher emits its first
    /// snapshot only after its first reply. Until then the webview renders the
    /// deck as pending — right for the seconds an ssh tunnel takes, wrong
    /// forever — so without this the fleet view has a spinner with no terminal
    /// state, which is worse than the late appearance it replaced.
    ///
    /// # Paused time, not fifteen real seconds — and paused at a POINT
    ///
    /// The clock is stopped only after `accepted_rx` resolves, which is the
    /// peer confirming it took the connection and read the request. That
    /// ordering is the test rather than an optimisation: `start_paused` would
    /// auto-advance from the first moment the runtime had nothing ready to
    /// poll, so a clock that jumped while the connect was still in flight would
    /// produce the same error message for a scenario nobody meant to write.
    /// Pausing here leaves exactly one thing outstanding — a read against a
    /// peer that is never going to write — and the runtime advances to the
    /// timeout because that is the only deadline left. Real socket I/O, real
    /// silence, and none of the fifteen seconds spent.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_deck_that_takes_the_connection_and_never_answers_is_reported_rather_than_awaited() {
        let (dir, socket) = scratch_socket("m14-silent");
        let listener = bind_trusted(&socket);
        let (accepted, accepted_rx) = tokio::sync::oneshot::channel::<()>();
        let (release, release_rx) = tokio::sync::oneshot::channel::<()>();
        let silent = tokio::spawn(unresponsive_daemon(listener, accepted, release_rx));

        let asking = {
            let socket = socket.clone();
            tokio::spawn(async move { hello(&socket).await })
        };
        accepted_rx
            .await
            .expect("the deck must have taken the connection and read the request");
        // Everything outstanding is now parked: this deck's reply, which is
        // never coming, and the stall the test releases below.
        tokio::time::pause();
        /*
            The outer bound is what turns a REGRESSION into a failure instead of
            a hang. Measured: with the timeout taken back out of `hello()` this
            test does not fail, it never returns — which in CI is a job burning
            its whole budget with nothing to read. Under a paused clock tokio
            advances to the NEAREST deadline, so `hello`'s own fifteen seconds
            fire first while it has one, and this fires only when it does not.
            Neither costs wall clock.
        */
        let outcome = tokio::time::timeout(Duration::from_secs(600), asking)
            .await
            .expect("hello() must bound its own wait rather than await a reply that is not coming")
            .expect("the handshake task must not panic");

        let _ = release.send(());
        let _ = silent.await;
        let _ = std::fs::remove_dir_all(dir);

        let error = outcome.expect_err("a deck that never answers must not resolve as connected");
        assert!(
            error.contains("did not answer"),
            "the elapsed case must say the deck took the connection and stalled, \
             rather than reading as a transport failure: {error}"
        );
        assert!(
            error.contains(&DECK_REPLY_TIMEOUT.as_secs().to_string()),
            "and name the bound it exceeded: {error}"
        );
    }

    /// **Test-plan item 10, and the risk this PRD is most likely to fail on.**
    /// Scenario: one observed deck accepts a handshake and never answers it,
    /// while a second, healthy deck is asked for its own. The healthy deck's
    /// handshake must complete promptly rather than queueing behind the
    /// unresponsive one.
    ///
    /// [`DaemonLinks::trusted`] holds **one async mutex over the whole map,
    /// across establishment**, and its own doc calls that the better of the two
    /// — which it is, for one deck: concurrent first-uses of the same deck
    /// collapse into one handshake. At N decks it inverts, because the callers
    /// queued behind the timeout are now OTHER decks. That is success criterion
    /// 2 of PRD #742, stated as a measurement precisely because it fails
    /// silently.
    ///
    /// **The property, not the lock's shape.** Nothing here asserts that a mutex
    /// was split, or that establishment moved out of it; either fix passes. What
    /// is asserted is that a healthy deck's handshake completes while another
    /// deck is mid-connect.
    ///
    /// The bound is five seconds against a sub-millisecond local handshake —
    /// three orders of magnitude of headroom, because `.config/nextest.toml`
    /// keeps `retries = 0` and a flaky timing test here would be worse than no
    /// test at all.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_unresponsive_deck_does_not_queue_another_decks_handshake() {
        let (dir_stalled, socket_stalled) = scratch_socket("m3-stall");
        let (dir_healthy, socket_healthy) = scratch_socket("m3-healthy");
        let stalled_listener = bind_trusted(&socket_stalled);
        let healthy_listener = bind_trusted(&socket_healthy);
        let (accepted, accepted_rx) = tokio::sync::oneshot::channel::<()>();
        let (release, release_rx) = tokio::sync::oneshot::channel::<()>();
        let stalled = tokio::spawn(unresponsive_daemon(stalled_listener, accepted, release_rx));
        let healthy = tokio::spawn(scripted_daemon_sequence(
            healthy_listener,
            vec![matching_hello()],
        ));

        let links = Arc::new(DaemonLinks::default());
        let unresponsive = Endpoint::Local(LocalEndpoint::at(&socket_stalled));
        let reachable = Endpoint::Local(LocalEndpoint::at(&socket_healthy));

        let blocked = {
            let links = Arc::clone(&links);
            tokio::spawn(async move {
                let _ = links.trusted(&unresponsive).await;
            })
        };
        accepted_rx
            .await
            .expect("the unresponsive deck must have taken the handshake");

        let outcome = tokio::time::timeout(Duration::from_secs(5), links.trusted(&reachable)).await;

        // Cleanup BEFORE the assertion, so the failing run still lets go of the
        // stalled connection and the scratch sockets.
        let _ = release.send(());
        let _ = stalled.await;
        blocked.abort();
        healthy.abort();
        let _ = std::fs::remove_dir_all(dir_stalled);
        let _ = std::fs::remove_dir_all(dir_healthy);

        let link = outcome
            .expect(
                "a healthy deck's handshake must not be queued behind an \
                 unreachable deck's connect — PRD #742 success criterion 2",
            )
            .expect("the healthy deck answered, so its link must establish");
        assert_eq!(link.connection().status, ConnectionStatus::Connected);
    }

    // -----------------------------------------------------------------------
    // PRD #742 M9 — the same fleet properties, against two REAL daemons
    //
    // Everything above this line answers a `scripted_daemon`: a hand-written
    // socket responder that replies with whatever the test handed it. Those are
    // genuine concurrency tests and they stay — they pin edge cases a real
    // server makes awkward (a daemon that accepts and never answers, a reply
    // sequence chosen per connection, a listing the test controls byte for
    // byte). What they cannot show is that the client folds and stamps
    // correctly against the thing it actually talks to.
    //
    // These run the PRODUCTION attach server in-process, twice, on two sockets.
    // What that adds over the scripted pair, item by item:
    //
    //   - the listener is the production `IpcListener` the real server
    //     accepts on, and `verify_endpoint_trusted`'s uid and exactly-`0o600`
    //     predicate runs against its inode (made owner-only without the
    //     production umask flip — see `RealDeck` for why);
    //   - the `Hello` reply, its `running_agents` summary and its capability
    //     advertisement are the daemon's own, not a fixture's;
    //   - `ListAgents` is the real handler joining a real `AgentPtyRegistry`
    //     holding real PTY children, so the records under test are minted by
    //     the registry rather than written by the test;
    //   - `SubscribeEvents` is a real push stream, so "a fold never crosses
    //     decks" can be asserted on the WIRE — deck B's subscription never
    //     carrying deck A's broadcast — rather than on two `AgentView` objects
    //     a test hand-fed.
    //
    // `examples/perf_baseline_probe.rs` is the worked precedent for binding the
    // production server over a Unix socket and driving real agents through it.
    // -----------------------------------------------------------------------

    /// One real daemon: the production attach server serving a real registry
    /// over a real Unix socket.
    ///
    /// **The bind happens on the calling thread, not inside the spawned task**,
    /// which is why nothing here polls for the socket to appear:
    /// the inode exists before `start` returns and `serve_attach` is handed
    /// the listener that created it. The perf probe's
    /// connect-until-it-works loop exists because it calls
    /// `run_attach_server_with_counter`, which binds inside the task; splitting
    /// the bind from the accept loop removes the race rather than waiting it
    /// out.
    ///
    /// **It does not bind with [`bind_attach_listener`]**, which flips the
    /// **process** umask around its `bind(2)`: under a plain `cargo test` the
    /// whole crate shares one process, and a sibling's `create_dir_all` landing
    /// inside the flip made a directory with no execute bit, whose next `bind`
    /// failed `EACCES` (issue #1078). [`crate::test_listener::bind_owner_only`]
    /// makes the same inode — this user's socket at exactly `0o600`, which is
    /// what `verify_endpoint_trusted` checks — without the flip, by making the
    /// socket's directory owner-only before binding in it. What these
    /// tests no longer exercise is the flip itself, the production helper's way
    /// of creating the inode owner-only with no bind-then-chmod window; the
    /// root crate's own tests cover that helper.
    ///
    /// [`bind_attach_listener`]: dot_agent_deck::daemon_protocol::bind_attach_listener
    #[cfg(unix)]
    struct RealDeck {
        dir: std::path::PathBuf,
        endpoint: Endpoint,
        registry: Arc<dot_agent_deck::agent_pty::AgentPtyRegistry>,
        /// The daemon-wide broadcast every `SubscribeEvents` stream forwards.
        /// Holding the `Sender` is how a test makes a REAL daemon push a real
        /// event frame to its own subscribers and to nobody else's.
        events: tokio::sync::broadcast::Sender<dot_agent_deck::event::BroadcastMsg>,
        server: tokio::task::JoinHandle<()>,
    }

    #[cfg(unix)]
    impl RealDeck {
        fn start(tag: &str) -> Self {
            use dot_agent_deck::daemon_protocol::serve_attach_with_counter;
            use dot_agent_deck::last_command::{LAST_COMMAND_FILE, LastCommandStore};
            let (dir, socket) = scratch_socket(tag);
            let registry = Arc::new(dot_agent_deck::agent_pty::AgentPtyRegistry::new());
            // The initial receiver is dropped immediately: a broadcast channel
            // stays open with none, and every reader in these tests is a real
            // `SubscribeEvents` connection the daemon subscribes on its own.
            let (events, _initial) = tokio::sync::broadcast::channel(64);
            let listener = crate::test_listener::bind_owner_only(&socket)
                .expect("bind the real attach socket");
            // Issue #1540: this deck's last command, kept in a store under its
            // own scratch directory — the production daemon loads one from its
            // state directory in `run_daemon_with`, and a deck that advertises
            // `last-command` with no store would record nothing.
            let mut app_state = dot_agent_deck::state::AppState::default();
            app_state.set_last_command_store(Arc::new(LastCommandStore::load(
                dir.join("state").join(LAST_COMMAND_FILE),
            )));
            let server = {
                let registry = Arc::clone(&registry);
                let events = events.clone();
                tokio::spawn(async move {
                    let _ = serve_attach_with_counter(
                        listener,
                        registry,
                        events,
                        Arc::new(AtomicUsize::new(0)),
                        Arc::new(tokio::sync::RwLock::new(app_state)),
                        None,
                        Arc::new(dot_agent_deck::scheduler::Scheduler::with_stderr_notifier()),
                        dot_agent_deck::spawn::new_reuse_registry(),
                        dot_agent_deck::worktree::new_worktree_registry(),
                    )
                    .await;
                })
            };
            Self {
                dir,
                endpoint: Endpoint::Local(LocalEndpoint::at(&socket)),
                registry,
                events,
                server,
            }
        }

        /// The daemon process this deck's `Hello` names (PRD #1666 part 2,
        /// G-fix4) — what a snapshot of it stamps on its rows, and so what an
        /// action on one of its agents is bound to. Every `RealDeck` serves
        /// from this test process, so they all name the same one.
        fn incarnation(&self) -> dot_agent_deck::daemon_client::Incarnation {
            dot_agent_deck::daemon_client::Incarnation::from(Some(
                dot_agent_deck::daemon_protocol::daemon_instance_id().to_string(),
            ))
        }

        /// A real PTY child under this daemon's registry, and the **registry's**
        /// own id for it.
        ///
        /// `cat` for the same reason the perf probe uses it: it reads its PTY
        /// and blocks, so the record stays live for the test's duration without
        /// any keep-alive of its own.
        ///
        /// Every registry mints ids from its own counter starting at 1, so the
        /// first agent on each of two decks is id `"1"` — which is the collision
        /// a bare-id key gets wrong, arrived at by the registry rather than
        /// staged by the test.
        fn spawn_agent(&self, pane_id: &str) -> String {
            use dot_agent_deck::agent_pty::{DOT_AGENT_DECK_PANE_ID, SpawnOptions};
            self.registry
                .spawn_agent(SpawnOptions {
                    command: Some("cat"),
                    env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane_id.to_string())],
                    ..SpawnOptions::default()
                })
                .expect("spawn a real PTY agent")
        }

        /// Stop answering, and reap the PTY children — the socket inode is left
        /// in place, so a client meeting this deck afterwards gets
        /// `ECONNREFUSED` rather than a missing file. That is what a killed
        /// daemon looks like to a held link.
        fn kill_server(&self) {
            self.server.abort();
            self.registry.shutdown_all();
        }

        fn shutdown(self) {
            self.kill_server();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Scenario: PRD #2662 M9a — a deck whose agent ids outlive its process
    /// (a cluster deck) is snapshotted, then its daemon restarts. The
    /// connection names the deck's id as the incarnation, as its agents are,
    /// and the process that answered beside it, which is what that process's
    /// card list is named by; after the restart the incarnation stays and the
    /// process is the successor's. A machine deck's connection names its
    /// process once, as the incarnation, with no `process` key.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_cluster_decks_connection_names_the_process_beside_the_decks_ids() {
        use crate::restart_binding_tests::RestartingDeck;
        let machine = RestartingDeck::start("m9a-machine", "machine-a");
        let links = DaemonLinks::default();
        let snapshot = snapshot_of(&machine.endpoint(), &links).await;
        assert_eq!(
            snapshot.connection.incarnation.as_deref(),
            Some("machine-a")
        );
        assert!(snapshot.connection.process.is_none());
        assert!(
            serde_json::to_value(&snapshot).unwrap()["connection"]
                .get("process")
                .is_none(),
            "a machine deck's connection is as it was"
        );

        let cluster = RestartingDeck::start("m9a-cluster", "a");
        cluster.name_agent_ids("deck-agent-ids");
        let links = DaemonLinks::default();
        let snapshot = snapshot_of(&cluster.endpoint(), &links).await;
        assert_eq!(
            snapshot.connection.incarnation.as_deref(),
            Some("deck-agent-ids")
        );
        assert!(
            snapshot
                .agents
                .iter()
                .all(|agent| agent.incarnation.as_deref() == Some("deck-agent-ids"))
        );
        assert_eq!(
            serde_json::to_value(&snapshot).unwrap()["connection"]["process"],
            serde_json::json!("a")
        );

        cluster.restart_as("b");
        links.invalidate(&cluster.endpoint()).await;
        let snapshot = snapshot_of(&cluster.endpoint(), &links).await;
        assert_eq!(
            snapshot.connection.incarnation.as_deref(),
            Some("deck-agent-ids")
        );
        assert_eq!(
            snapshot
                .connection
                .process
                .as_ref()
                .and_then(|p| p.as_deref()),
            Some("b")
        );
    }

    /// Scenario: PRD #2662 M9b (CLAUDE.md rule 22) — a cluster deck's agent
    /// runs, and the deck's daemon is replaced; the successor could not take
    /// the agent back and kept its sandbox, so it lists the agent as lost with
    /// why. The desktop's snapshot after the replacement gives that agent's
    /// tile what the TUI's card shows: `Substrate · link lost`, Error, and the
    /// `Ended:` line saying the sandbox was kept and that closing the agent
    /// deletes it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_kept_agent_is_shown_ended_after_the_deck_is_replaced() {
        use crate::restart_binding_tests::RestartingDeck;
        use dot_agent_deck::agent_pty::{
            AgentRecord, KEPT_LEAD, KEPT_TAIL, LinkView, PlacementView,
        };
        let why = "the agent image's dot-agent-deck is too old to be taken back after DOT Deck restarts, so the agent cannot be taken back; rebuild the image to keep agents across restarts";
        let record = |placement: PlacementView| -> AgentRecord {
            let mut record: AgentRecord = serde_json::from_value(serde_json::json!({
                "id": "1",
                "pane_id_env": "pane-1",
                "cwd": "/project",
                "rows": 24,
                "cols": 80,
            }))
            .expect("an agent record");
            record.placement = Some(placement);
            record
        };
        let deck = RestartingDeck::start("m9b-kept", "a");
        deck.name_agent_ids("deck-agent-ids");
        deck.list(vec![record(PlacementView {
            link: LinkView::Connected,
            ..PlacementView::default()
        })]);
        let links = DaemonLinks::default();
        let before = snapshot_of(&deck.endpoint(), &links).await;
        let running = before.agents.iter().find(|a| a.id == "1").expect("agent 1");
        assert_eq!(running.placement.as_deref(), Some("Substrate"));
        assert_eq!(running.kept_line, None);

        deck.restart_as("b");
        deck.list(vec![record(PlacementView {
            link: LinkView::Failed,
            kept: Some(why.into()),
            ..PlacementView::default()
        })]);
        links.invalidate(&deck.endpoint()).await;
        let after = snapshot_of(&deck.endpoint(), &links).await;
        let kept = after
            .agents
            .iter()
            .find(|a| a.id == "1")
            .expect("the kept agent is still listed after the replacement");
        assert_eq!(kept.placement.as_deref(), Some("Substrate · link lost"));
        assert_eq!(kept.status, "error");
        assert_eq!(
            kept.kept_line.as_deref(),
            Some(format!("{KEPT_LEAD}{why}. {KEPT_TAIL}").as_str())
        );
    }

    /// Scenario: a real deck with no agents is snapshotted. Its connection
    /// still names the daemon process that answered, so a restarted deck that
    /// lists nobody is told apart from the process before it; a deck that is
    /// not answering names none.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_connected_snapshot_names_its_process_even_with_no_agents() {
        let deck = RealDeck::start("g7c-process");
        let links = DaemonLinks::default();
        let snapshot = snapshot_of(&deck.endpoint, &links).await;
        let expected = deck.incarnation();
        let endpoint = deck.endpoint.clone();
        deck.shutdown();

        assert_eq!(snapshot.connection.status, ConnectionStatus::Connected);
        assert!(snapshot.agents.is_empty());
        assert_eq!(snapshot.connection.incarnation, expected);
        assert_eq!(
            serde_json::to_value(&snapshot).unwrap()["connection"]["incarnation"],
            serde_json::json!(expected.as_deref().expect("a named process"))
        );

        let gone = crate::dto::disconnected_snapshot(&endpoint, "not answering");
        assert!(gone.connection.incarnation.is_unnamed());
        assert!(
            serde_json::to_value(&gone).unwrap()["connection"]
                .get("incarnation")
                .is_none()
        );
    }

    /// The real-daemon sibling of
    /// [`tests::two_decks_running_the_same_agent_id_never_share_one_deck_identity`].
    /// Scenario: two production attach servers are running on two sockets, each
    /// with one real PTY agent, and both are snapshotted concurrently. Both
    /// registries mint `"1"` for their first agent, so the two snapshots carry
    /// the same agent id and must still carry different deck identities.
    ///
    /// **What the real server adds.** The scripted version writes the colliding
    /// id into its own `ListAgents` reply; here the collision is produced by two
    /// independent `AgentPtyRegistry` id counters, which is where it comes from
    /// in production. The `Hello` each deck answers is the daemon's own, so the
    /// classification, the capability capture and the running-agent summary are
    /// all on the real path, and `verify_endpoint_trusted` runs against a real
    /// server's owner-only inode.
    ///
    /// **What it does not prove.** Two LOCAL decks differ in their describe
    /// string as well as in their identity, so this pair is separable either
    /// way; the pair that is *not* — two remote rows differing only in socket
    /// path, identity file or jump host — needs a settings document rather than
    /// a listening socket and stays at
    /// `dto::tests::the_snapshot_fleet_is_the_observed_set_selected_first`. It
    /// also says nothing about what the webview renders: no test in this
    /// repository can (#953).
    #[cfg(unix)]
    #[tokio::test]
    async fn two_real_daemons_serving_the_same_agent_id_never_share_one_deck_identity() {
        let deck_a = RealDeck::start("m9-ident-a");
        let deck_b = RealDeck::start("m9-ident-b");
        let id_a = deck_a.spawn_agent("pane-a");
        let id_b = deck_b.spawn_agent("pane-b");
        assert_eq!(
            id_a, id_b,
            "two registries must really mint the same first id, or this test \
             proves nothing"
        );

        let links = DaemonLinks::default();
        let (snapshot_a, snapshot_b) = tokio::join!(
            snapshot_of(&deck_a.endpoint, &links),
            snapshot_of(&deck_b.endpoint, &links),
        );

        let endpoint_a = deck_a.endpoint.clone();
        let endpoint_b = deck_b.endpoint.clone();
        deck_a.shutdown();
        deck_b.shutdown();

        assert_eq!(snapshot_a.connection.status, ConnectionStatus::Connected);
        assert_eq!(snapshot_b.connection.status, ConnectionStatus::Connected);
        assert_eq!(
            snapshot_a
                .agents
                .iter()
                .map(|agent| agent.id.as_str())
                .collect::<Vec<_>>(),
            vec![id_a.as_str()],
        );
        assert_eq!(
            snapshot_b
                .agents
                .iter()
                .map(|agent| agent.id.as_str())
                .collect::<Vec<_>>(),
            vec![id_b.as_str()],
        );

        assert_ne!(
            snapshot_a.connection.deck_id, snapshot_b.connection.deck_id,
            "two real daemons must never be emitted under one identity — the \
             frontend's (daemonId, agentId) key collapses and two fleets render \
             as one"
        );
        assert_eq!(snapshot_a.connection.deck_id, deck_wire_id(&endpoint_a));
        assert_eq!(snapshot_b.connection.deck_id, deck_wire_id(&endpoint_b));
        assert_ne!(
            snapshot_a.connection.socket_path, snapshot_b.connection.socket_path,
            "and the label beside the key still names each deck for a reader"
        );
    }

    /// The real-daemon sibling of
    /// [`tests::a_fold_for_one_deck_never_reaches_another_decks_snapshot`], and
    /// the one place the isolation is asserted on the **wire** rather than on
    /// two objects. Scenario: two production attach servers each run one agent
    /// that reports the same registry id `"1"` on the same pane id, the client
    /// holds a real `SubscribeEvents` stream to each, and deck A broadcasts a
    /// `ToolStart`. Deck A's stream must carry it, deck B's stream must not, and
    /// the two snapshots must show each deck's own tool.
    ///
    /// **What the real server adds.** The scripted version hand-applies the
    /// event to `view_a`, so all it can show is that two `AgentView`s are two
    /// objects — which M3's Work Log records as a property that "cannot fail".
    /// Here the event goes into deck A's real daemon-wide broadcast, is
    /// serialised by the real `handle_subscribe_events`, and is read back off a
    /// real socket; the assertion that deck B's subscription's **first** frame
    /// is B's own sentinel is what pins that A's broadcast never reached B's
    /// stream. A's was sent first, so anything that could cross would already be
    /// queued ahead of it.
    ///
    /// The two agents deliberately share **both** the registry id and the pane
    /// id, so nothing but per-deck isolation separates the two folds.
    ///
    /// **What it does not prove.** That the *watcher* stamps its own endpoint on
    /// what it emits — that needs an `AppHandle` and is the `R: Runtime` refactor
    /// deferred to #953, recorded as a residual at M3 and unchanged here.
    #[cfg(unix)]
    #[tokio::test]
    async fn one_real_decks_broadcast_never_reaches_another_real_decks_stream_or_fold() {
        let deck_a = RealDeck::start("m9-fold-a");
        let deck_b = RealDeck::start("m9-fold-b");
        let id_a = deck_a.spawn_agent("pane-1");
        let id_b = deck_b.spawn_agent("pane-1");
        assert_eq!(id_a, id_b, "both decks must really run the same agent id");

        let links = DaemonLinks::default();
        let mut view_a = AgentView::default();
        let mut view_b = AgentView::default();
        let (first_a, first_b) = tokio::join!(
            snapshot_with(&deck_a.endpoint, &links, Some(&mut view_a)),
            snapshot_with(&deck_b.endpoint, &links, Some(&mut view_b)),
        );
        assert_eq!(first_a.connection.status, ConnectionStatus::Connected);
        assert_eq!(first_b.connection.status, ConnectionStatus::Connected);

        // Two real subscriptions, held at once — the fleet's shape, and the
        // thing #741 never had.
        let mut stream_a = links
            .trusted(&deck_a.endpoint)
            .await
            .expect("deck A is up")
            .client
            .subscribe_events()
            .await
            .expect("subscribe to deck A");
        let mut stream_b = links
            .trusted(&deck_b.endpoint)
            .await
            .expect("deck B is up")
            .client
            .subscribe_events()
            .await
            .expect("subscribe to deck B");

        // Deck A broadcasts FIRST, so anything able to cross has a head start.
        deck_a
            .events
            .send(tool_event_for("pane-1", &id_a, "Bash"))
            .expect("deck A's subscriber is registered");
        let from_a = stream_a
            .next_event()
            .await
            .expect("deck A's stream is healthy")
            .expect("deck A pushed its own broadcast");
        view_a.apply(&from_a);

        deck_b
            .events
            .send(tool_event_for("pane-1", &id_b, "Grep"))
            .expect("deck B's subscriber is registered");
        let from_b = stream_b
            .next_event()
            .await
            .expect("deck B's stream is healthy")
            .expect("deck B pushed its own broadcast");
        view_b.apply(&from_b);

        let (second_a, second_b) = tokio::join!(
            snapshot_with(&deck_a.endpoint, &links, Some(&mut view_a)),
            snapshot_with(&deck_b.endpoint, &links, Some(&mut view_b)),
        );

        drop(stream_a);
        drop(stream_b);
        deck_a.shutdown();
        deck_b.shutdown();

        // The wire half: B's first frame was B's own, so A's broadcast was
        // never on B's stream.
        assert_eq!(
            tool_name_of(&from_b),
            Some("Grep".to_string()),
            "deck B's subscription must never carry deck A's broadcast"
        );
        assert_eq!(tool_name_of(&from_a), Some("Bash".to_string()));

        // The fold half: same agent id, same pane id, different decks.
        assert_eq!(
            active_tool_of(&second_a, &id_a),
            Some("Bash".to_string()),
            "the broadcasting deck's own snapshot must show its agent working"
        );
        assert_eq!(
            active_tool_of(&second_b, &id_b),
            Some("Grep".to_string()),
            "and the other deck's snapshot must show ITS agent's tool, not A's"
        );
    }

    /// The tool name a broadcast names, for the wire-level half of the fold
    /// test — `active_tool_of` reads a rendered snapshot, this reads the frame
    /// that produced it.
    #[cfg(unix)]
    fn tool_name_of(msg: &dot_agent_deck::event::BroadcastMsg) -> Option<String> {
        match msg {
            dot_agent_deck::event::BroadcastMsg::Event(event) => event.tool_name.clone(),
            _ => None,
        }
    }

    /// **PRD #742 success criterion 2, half one: a deck that STOPPED answering.**
    /// Scenario: two production attach servers are up and both have been
    /// snapshotted, so the client holds a link to each; one server is then
    /// killed and both decks are refreshed concurrently. The dead deck must
    /// degrade on its own — a disconnected snapshot carrying its own name — and
    /// the survivor must answer in full, with its own agent, inside a bound.
    ///
    /// **What the real server adds.** The scripted decks cannot be killed in a
    /// way that resembles a killed daemon: a scripted responder either answers
    /// or was told in advance not to. Here the accept loop is aborted with the
    /// socket inode left in place, which is exactly what a `daemon stop` leaves
    /// behind, so the survivor's refresh races a held link whose client is about
    /// to meet `ECONNREFUSED` — the path `snapshot_with` invalidates on and the
    /// one that decides whether a dead deck's failure is per-deck or fleet-wide.
    ///
    /// **What it does not prove.** That an unreachable deck does not *queue*
    /// another deck's handshake: a killed daemon fails fast, so the timeout here
    /// bounds a degradation rather than a stall. The stall is the sibling test
    /// below, and the deterministic scripted version is
    /// [`tests::an_unresponsive_deck_does_not_queue_another_decks_handshake`].
    #[cfg(unix)]
    #[tokio::test]
    async fn a_killed_real_deck_degrades_alone_and_the_survivor_answers_in_full() {
        let survivor = RealDeck::start("m9-alive");
        let doomed = RealDeck::start("m9-doomed");
        let survivor_agent = survivor.spawn_agent("pane-alive");
        doomed.spawn_agent("pane-doomed");

        let links = DaemonLinks::default();
        let (before_survivor, before_doomed) = tokio::join!(
            snapshot_of(&survivor.endpoint, &links),
            snapshot_of(&doomed.endpoint, &links),
        );
        assert_eq!(
            before_survivor.connection.status,
            ConnectionStatus::Connected
        );
        assert_eq!(before_doomed.connection.status, ConnectionStatus::Connected);
        assert_eq!(links.held().await, 2, "both decks are held");

        // The daemon goes away; its socket inode does not, which is what a held
        // link meets in production.
        doomed.kill_server();

        let outcome = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                snapshot_of(&survivor.endpoint, &links),
                snapshot_of(&doomed.endpoint, &links),
            )
        })
        .await;

        let survivor_endpoint = survivor.endpoint.clone();
        let doomed_endpoint = doomed.endpoint.clone();
        survivor.shutdown();
        doomed.shutdown();

        let (after_survivor, after_doomed) = outcome.expect(
            "one dead deck must not stall another deck's refresh — PRD #742 \
             success criterion 2",
        );
        assert_eq!(
            after_survivor.connection.status,
            ConnectionStatus::Connected,
            "the surviving deck must keep answering: {:?}",
            after_survivor.connection.error
        );
        assert_eq!(
            after_survivor
                .agents
                .iter()
                .map(|agent| agent.id.as_str())
                .collect::<Vec<_>>(),
            vec![survivor_agent.as_str()],
            "and must still carry its own agent"
        );
        assert_eq!(
            after_survivor.connection.deck_id,
            deck_wire_id(&survivor_endpoint)
        );

        assert_eq!(
            after_doomed.connection.status,
            ConnectionStatus::Disconnected,
            "the dead deck must report its own failure"
        );
        assert!(after_doomed.connection.error.is_some(), "and must say why");
        assert!(after_doomed.agents.is_empty());
        assert_eq!(
            after_doomed.connection.deck_id,
            deck_wire_id(&doomed_endpoint),
            "a degraded deck is still named as itself, or the fleet cannot show \
             which group went down"
        );
    }

    /// **PRD #742 success criterion 2, half two: a deck that ACCEPTS and never
    /// answers.** Scenario: one deck's socket is bound by the production binder
    /// and a connection on it is accepted and then held without a reply, so a
    /// `trusted()` against it is parked inside `hello()` for as long as the test
    /// wants; a second, fully real deck is then asked for a complete snapshot.
    /// That snapshot must come back inside a bound, with the real deck's own
    /// agent in it.
    ///
    /// **What the real server adds over the scripted sibling.** The scripted
    /// version's healthy deck answers exactly one canned `Hello` frame, so it
    /// pins `DaemonLinks::trusted` and stops there. Here the healthy side is a
    /// production attach server and the assertion is a whole `snapshot_of` —
    /// handshake, capability capture and a real `ListAgents` join — so a
    /// regression that unqueued the handshake and requeued the listing would be
    /// caught. The stalled side's inode is owner-only, so the trust check it
    /// passes on the way in is the production one.
    ///
    /// **What is scripted here, stated rather than implied.** Only the
    /// *withholding of the reply*. A real daemon always answers, so a
    /// deterministic stall cannot be built out of one — the connection is
    /// accepted on a production `IpcListener` and then simply not served, which
    /// is the condition being modelled (a daemon wedged before its reply) and
    /// not a fixture standing in for one. The `accepted` oneshot is what makes
    /// it deterministic: the healthy deck is not asked for anything until the
    /// stalled deck is provably holding the handshake.
    ///
    /// The five-second bound is three orders of magnitude over a sub-millisecond
    /// local snapshot, for the reason the scripted sibling gives:
    /// `.config/nextest.toml` keeps `retries = 0`, so a flaky timing test here
    /// would be worse than no test at all.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_unresponsive_deck_does_not_queue_a_real_decks_whole_snapshot() {
        use dot_agent_deck::daemon_protocol::read_frame;

        let (stalled_dir, stalled_socket) = scratch_socket("m9-stall");
        let stalled_listener = crate::test_listener::bind_owner_only(&stalled_socket)
            .expect("bind the stalled deck's socket");
        let healthy = RealDeck::start("m9-healthy");
        let healthy_agent = healthy.spawn_agent("pane-healthy");

        let (accepted, accepted_rx) = tokio::sync::oneshot::channel::<()>();
        let (release, release_rx) = tokio::sync::oneshot::channel::<()>();
        let stalled_server = tokio::spawn(async move {
            let stream = stalled_listener.accept().await.expect("accept one client");
            // The write half is kept bound: dropping it half-closes the socket
            // and the client would see EOF instead of a stall.
            let (mut reader, _writer) = stream.into_split();
            let _ = read_frame(&mut reader).await;
            let _ = accepted.send(());
            let _ = release_rx.await;
        });

        let links = Arc::new(DaemonLinks::default());
        let stalled_endpoint = Endpoint::Local(LocalEndpoint::at(&stalled_socket));
        let blocked = {
            let links = Arc::clone(&links);
            tokio::spawn(async move {
                let _ = links.trusted(&stalled_endpoint).await;
            })
        };
        accepted_rx.await.expect(
            "the stalled deck must be holding the handshake before the \
                     healthy deck is asked for anything",
        );

        let outcome = tokio::time::timeout(
            Duration::from_secs(5),
            snapshot_of(&healthy.endpoint, &links),
        )
        .await;

        // Cleanup BEFORE the assertions, so a failing run still lets go of the
        // parked connection, the PTY child and the scratch sockets.
        let _ = release.send(());
        let _ = stalled_server.await;
        blocked.abort();
        let healthy_endpoint = healthy.endpoint.clone();
        healthy.shutdown();
        let _ = std::fs::remove_dir_all(&stalled_dir);

        let snapshot = outcome.expect(
            "a healthy deck's whole snapshot must not be queued behind an \
             unresponsive deck's handshake — PRD #742 success criterion 2",
        );
        assert_eq!(
            snapshot.connection.status,
            ConnectionStatus::Connected,
            "{:?}",
            snapshot.connection.error
        );
        assert_eq!(
            snapshot
                .agents
                .iter()
                .map(|agent| agent.id.as_str())
                .collect::<Vec<_>>(),
            vec![healthy_agent.as_str()],
            "the listing has to have completed too, not only the handshake"
        );
        assert_eq!(snapshot.connection.deck_id, deck_wire_id(&healthy_endpoint));
    }

    /// **Fleet membership against real servers.** Scenario: two production
    /// attach servers are observed and both held; the teardown pair
    /// `retarget_selection` runs — `DaemonLinks::invalidate_all` followed by
    /// `EndpointTunnels::retain` over the surviving key — is then applied, and
    /// the surviving deck is refreshed. The departed deck must stop being held,
    /// and the survivor's snapshot must be unaffected: connected, its own agent,
    /// its own identity, with nothing re-established for the deck that left.
    ///
    /// **What the real server adds.** That the survivor really answers after the
    /// teardown rather than returning something cached — its link was cleared by
    /// `invalidate_all`, so the snapshot below is a fresh handshake and a fresh
    /// listing against a daemon that has been running the whole time.
    ///
    /// **What it does not prove.** The settings-document half. `observed_fleet`
    /// and `DesktopSnapshot.fleet` are derived from the applied
    /// `EndpointSettings`, and a stored `[[endpoints.remote]]` row is remote by
    /// construction (`EndpointSettings::connectable_endpoints` leads with
    /// `Endpoint::local()` and extends with remote rows only) — so a fleet of
    /// two *local* real daemons cannot be expressed as a document at all. That
    /// half stays at `dto::tests::the_snapshot_fleet_is_the_observed_set_selected_first`,
    /// which needs a document and no listening socket. What is asserted here is
    /// the map-level half a document cannot reach: the transports and links
    /// themselves.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_real_deck_that_left_the_fleet_stops_being_held_and_the_survivor_is_unaffected() {
        use std::collections::HashSet;

        let kept = RealDeck::start("m9-kept");
        let dropped = RealDeck::start("m9-dropped");
        let kept_agent = kept.spawn_agent("pane-kept");
        dropped.spawn_agent("pane-dropped");

        let links = DaemonLinks::default();
        let tunnels = links.tunnels();
        let (kept_first, dropped_first) = tokio::join!(
            snapshot_of(&kept.endpoint, &links),
            snapshot_of(&dropped.endpoint, &links),
        );
        assert_eq!(kept_first.connection.status, ConnectionStatus::Connected);
        assert_eq!(dropped_first.connection.status, ConnectionStatus::Connected);
        assert_eq!(links.held().await, 2);
        assert_eq!(tunnels.held().await, 2);

        // Exactly what `retarget_selection` does to these two maps, in its own
        // order, with `dropped` no longer in the observed set.
        let observed: HashSet<_> = std::iter::once(kept.endpoint.identity()).collect();
        links.invalidate_all().await;
        tunnels.retain(&observed).await;
        assert_eq!(links.held().await, 0, "invalidate_all clears both links");
        assert_eq!(
            tunnels.held().await,
            1,
            "and retain keeps exactly the observed deck's transport"
        );

        let after = snapshot_of(&kept.endpoint, &links).await;

        let kept_endpoint = kept.endpoint.clone();
        let held_links = links.held().await;
        let held_tunnels = tunnels.held().await;
        kept.shutdown();
        dropped.shutdown();

        assert_eq!(
            after.connection.status,
            ConnectionStatus::Connected,
            "the surviving deck must re-handshake and answer: {:?}",
            after.connection.error
        );
        assert_eq!(
            after
                .agents
                .iter()
                .map(|agent| agent.id.as_str())
                .collect::<Vec<_>>(),
            vec![kept_agent.as_str()],
            "with its own agent and nobody else's"
        );
        assert_eq!(after.connection.deck_id, deck_wire_id(&kept_endpoint));
        assert_eq!(
            held_links, 1,
            "only the observed deck is held again — a refresh must not \
             re-establish the deck that left"
        );
        assert_eq!(
            held_tunnels, 1,
            "and its transport is not re-acquired either"
        );
    }

    // -----------------------------------------------------------------------
    // PRD #1223 M3 — a deck-targeted plain-agent start, against two REAL
    // daemons
    //
    // The two decks of an All Decks fleet cannot both be local: a settings
    // document names the local deck and REMOTE rows, nothing else (see the
    // membership test above). So the "other" deck is a remote row whose
    // transport `EndpointTunnels::insert_route` points at a second production
    // attach server — the forwarded socket an `ssh -L` would hand the client,
    // with the ssh hop taken out. The local deck is the first server, and
    // because no document can name it, it is moved with `crate::local_deck`'s
    // per-thread test seam — not `DOT_AGENT_DECK_ATTACH_SOCKET`, which is
    // process-global and moved the local deck for every sibling test under a
    // plain `cargo test` (issue #1078).
    // -----------------------------------------------------------------------

    /// An All Decks document with one remote row, and the endpoint that row
    /// resolves to.
    #[cfg(unix)]
    fn all_decks_with_one_remote_row(host: &str) -> (crate::settings::DesktopSettings, Endpoint) {
        use crate::settings::{
            DesktopSettings, EndpointId, EndpointSettings, RemoteEndpointSettings, Selection,
        };
        use dot_agent_deck::remote_tunnel::{Hostname, RemoteSocketPath};
        let mut row = RemoteEndpointSettings::new(
            EndpointId::parse("deck000000000001").expect("a valid id"),
            Hostname::parse(host).expect("a valid host"),
        );
        row.socket = Some(RemoteSocketPath::parse("/run/deck.sock").expect("a path"));
        let settings = DesktopSettings {
            endpoints: Some(EndpointSettings {
                remote: vec![row],
                selection: Selection::All,
            }),
            ..DesktopSettings::default()
        };
        let remote = settings
            .connectable_endpoints()
            .into_iter()
            .nth(1)
            .expect("the row is connectable");
        (settings, remote)
    }

    /// Add a second remote row, `host`, to settings built by
    /// [`all_decks_with_one_remote_row`], and return its endpoint.
    #[cfg(unix)]
    fn add_remote_row(settings: &mut crate::settings::DesktopSettings, host: &str) -> Endpoint {
        use crate::settings::{EndpointId, RemoteEndpointSettings};
        use dot_agent_deck::remote_tunnel::{Hostname, RemoteSocketPath};
        let mut row = RemoteEndpointSettings::new(
            EndpointId::parse("deck000000000002").expect("a valid id"),
            Hostname::parse(host).expect("a valid host"),
        );
        row.socket = Some(RemoteSocketPath::parse("/run/deck.sock").expect("a path"));
        settings
            .endpoints
            .as_mut()
            .expect("built by all_decks_with_one_remote_row")
            .remote
            .push(row);
        settings
            .connectable_endpoints()
            .into_iter()
            .nth(2)
            .expect("the second row is connectable")
    }

    /// Make `local` this test's local deck and apply `settings`, asserting the
    /// fixture really selects All Decks with the local deck in force — the
    /// state under which the old arm went to the wrong deck. The local deck
    /// moves back when the returned guard drops; the selection stays applied,
    /// so the caller holds `SELECTION_LOCK`.
    #[cfg(unix)]
    fn apply_all_decks_over(
        local: &RealDeck,
        settings: &crate::settings::DesktopSettings,
    ) -> crate::local_deck::test_override::LocalDeckOverride {
        let socket = local
            .endpoint
            .as_local()
            .expect("a RealDeck is local")
            .path()
            .to_path_buf();
        let local_deck = crate::local_deck::test_override::point_local_deck_at(&socket);
        crate::dto::apply_settings_selection(settings);
        assert_eq!(
            crate::dto::selected_endpoint().identity(),
            local.endpoint.identity(),
            "fixture: All Decks resolves to the local deck, which is the real daemon `local`"
        );
        local_deck
    }

    /// A plain `cat` agent with a name no fixture agent carries, so where it
    /// landed can be read off either registry without trusting ids, which both
    /// daemons mint from their own counters.
    #[cfg(unix)]
    fn plain_start(name: &str) -> crate::StartAgentRequest {
        crate::StartAgentRequest {
            repository: None,
            size: None,
            command: Some("cat".into()),
            cwd: None,
            display_name: Some(name.into()),
            rows: Some(24),
            cols: Some(80),
            authoring_kind: None,
            whats_new_seed: None,
        }
    }

    /// `(id, display name)` for every agent a real registry holds.
    #[cfg(unix)]
    fn named_records(deck: &RealDeck) -> Vec<(String, Option<String>)> {
        deck.registry
            .agent_records()
            .into_iter()
            .map(|record| (record.id, record.display_name))
            .collect()
    }

    /// Scenario (issue #1073): under **All daemons**, with the local deck
    /// selected and a remote row routed to a second real daemon, Stop daemon
    /// names the REMOTE deck. While it runs an agent the stop is refused with
    /// the app's own sentence (no CLI `--force` advice), and both decks keep
    /// their agents. Once that deck is idle the same stop goes over the wire
    /// verb and the deck drains and stops, while the local deck — the selected
    /// one — is untouched and still answering. A deck id this app does not
    /// observe is refused before any deck is contacted.
    ///
    /// **What it fails against.** The arm this replaced read the selection and
    /// refused anything but the local deck, so the remote deck could not be
    /// stopped at all, and a stop meant for it would have reached `local`.
    #[cfg(unix)]
    #[tokio::test]
    async fn stop_daemon_stops_the_deck_it_names_not_the_selected_one() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("1073-stop-local");
        let remote = RealDeck::start("1073-stop-remote");
        let local_agent = local.spawn_agent("pane-local");
        let remote_agent = remote.spawn_agent("pane-remote");
        let (settings, remote_endpoint) = all_decks_with_one_remote_row("build-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        state
            .tunnels
            .insert_route(
                &remote_endpoint,
                remote.endpoint.as_local().expect("local socket").path(),
            )
            .await;
        let remote_wire = deck_wire_id(&remote_endpoint);

        let unknown = crate::stop_daemon_action(&state, "deck-00000000000000ff", false).await;
        let handshakes_for_unknown = state.daemon.handshake_count();
        let busy = crate::stop_daemon_action(&state, &remote_wire, false).await;
        let remote_after_refusal = named_records(&remote);

        // The same remote row, now routed to an idle daemon. The production
        // daemon exits once its drain notifies it; a `RealDeck` has no such
        // hook, so the test stops answering at that point, which is what lets
        // the stop confirm rather than run out its confirmation budget.
        let idle_remote = RealDeck::start("1073-stop-remote-idle");
        state
            .tunnels
            .insert_route(
                &remote_endpoint,
                idle_remote
                    .endpoint
                    .as_local()
                    .expect("local socket")
                    .path(),
            )
            .await;
        state.daemon.invalidate(&remote_endpoint).await;
        let exits = {
            let registry = Arc::clone(&idle_remote.registry);
            let server = idle_remote.server.abort_handle();
            tokio::spawn(async move {
                while !registry.is_shutting_down() {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                server.abort();
            })
        };
        let stopped = crate::stop_daemon_action(&state, &remote_wire, false).await;
        let drained = idle_remote.registry.is_shutting_down();
        exits.abort();
        let local_snapshot = snapshot_of(&local.endpoint, &DaemonLinks::default()).await;
        let on_local = named_records(&local);
        local.shutdown();
        remote.shutdown();
        idle_remote.shutdown();

        let unknown = unknown.expect_err("a deck this app does not observe is refused");
        assert!(
            unknown.message().contains("not one this app is observing"),
            "{unknown:?}"
        );
        assert_eq!(handshakes_for_unknown, 0, "no deck was contacted for it");

        // PRD #1790 review R10: the refusal is the TUI's, line for line — the
        // daemon's summary, the agent that holds it up, and the CLI's way to
        // stop anyway (CLAUDE.md rule 22).
        let busy = busy.expect_err("a deck running an agent refuses the stop");
        let crate::dto::DesktopActionError::StopRefused(refused) = &busy else {
            panic!("a refusal arrives as data: {busy:?}");
        };
        assert!(
            refused.summary.contains("1 managed agent(s) running"),
            "the daemon's own summary: {refused:?}"
        );
        assert_eq!(
            refused.stop_held_by,
            vec![format!(
                "{remote_agent} — {}",
                dot_agent_deck::interrupted_work::FORECAST_NONE
            )],
            "the agent that holds the stop up, by the daemon's name for it"
        );
        assert!(
            refused
                .message
                .ends_with(dot_agent_deck::daemon_stop::STOP_ANYWAY_HINT),
            "the CLI's way to stop anyway: {refused:?}"
        );
        assert_eq!(
            remote_after_refusal,
            vec![(remote_agent, None)],
            "a refused stop takes nothing down"
        );

        let (scope, message) = stopped.expect("an idle remote deck stops over the wire");
        assert_eq!(
            scope.identity(),
            remote_endpoint.identity(),
            "the deck it named"
        );
        assert_eq!(message, "Daemon stopped gracefully.");
        assert!(drained, "the remote daemon drained itself on the wire stop");

        assert_eq!(
            local_snapshot.connection.status,
            ConnectionStatus::Connected,
            "the selected local deck is still answering"
        );
        assert_eq!(on_local, vec![(local_agent, None)], "and keeps its agent");
    }

    /// Scenario (PRD #1790 review F3): Stop daemon on the local deck, whose
    /// daemon fails the capability query. It is sent nothing but the question,
    /// and the action says the stop could not be checked and how to stop
    /// anyway, as the TUI's Stop does. A regression to the pid stop takes this
    /// test process down: the scripted daemon is in it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_local_stop_that_cannot_be_checked_stops_nothing() {
        use dot_agent_deck::daemon_protocol::{KIND_REQ, KIND_RESP, read_frame, write_frame};
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let (dir, socket) = scratch_socket("1790-stop-unchecked");
        let listener = crate::test_listener::bind_owner_only(&socket).expect("bind the deck");
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let server = {
            let sent = Arc::clone(&sent);
            tokio::spawn(async move {
                while let Ok(mut stream) = listener.accept().await {
                    let Ok(Some((kind, payload))) = read_frame(&mut stream).await else {
                        continue;
                    };
                    let request: serde_json::Value =
                        serde_json::from_slice(&payload).unwrap_or_default();
                    sent.lock().unwrap().push((kind, request["op"].clone()));
                    let reply = serde_json::to_vec(&AttachResponse::err("not now")).unwrap();
                    let _ = write_frame(&mut stream, KIND_RESP, &reply).await;
                }
            })
        };
        let _local_deck = crate::local_deck::test_override::point_local_deck_at(&socket);
        crate::dto::apply_settings_selection(&crate::settings::DesktopSettings::default());
        let state = crate::terminal::DesktopState::default();
        let deck = deck_wire_id(&Endpoint::Local(LocalEndpoint::at(&socket)));
        let stopped = crate::stop_daemon_action(&state, &deck, false).await;
        server.abort();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(
            stopped.expect_err("the stop is refused").message(),
            format!(
                "{} {}",
                dot_agent_deck::daemon_stop::STOP_UNCHECKED,
                dot_agent_deck::daemon_stop::STOP_ANYWAY_HINT
            )
        );
        let sent = sent.lock().unwrap();
        assert!(!sent.is_empty(), "the daemon was asked");
        assert!(
            sent.iter()
                .all(|(kind, op)| *kind == KIND_REQ && op == "hello"),
            "and sent nothing else: {sent:?}"
        );
    }

    /// Scenario (issue #1073): which decks say Stop daemon cannot act on them.
    /// The local deck never does — the pid stop reaches a daemon of any
    /// version. A remote deck does only when its `Hello` did not advertise the
    /// wire stop, and the classifier reads that off the reply.
    #[cfg(unix)]
    #[test]
    fn only_a_remote_deck_without_the_wire_stop_says_it_cannot_be_stopped() {
        let (_, remote) = all_decks_with_one_remote_row("build-box.example.com");
        let local = Endpoint::Local(LocalEndpoint::at("/tmp/attach.sock"));
        assert_eq!(stop_daemon_reason(&local, false), None);
        assert_eq!(stop_daemon_reason(&local, true), None);
        assert_eq!(stop_daemon_reason(&remote, true), None);
        let reason = stop_daemon_reason(&remote, false).expect("an older remote deck says why");
        assert!(reason.contains("dot-agent-deck daemon stop"), "{reason}");

        let mut hello = AttachResponse::hello(PROTOCOL_VERSION);
        hello.capabilities = Some(vec![
            dot_agent_deck::daemon_protocol::CAP_STOP_DAEMON.to_string(),
        ]);
        assert!(
            classify_handshake_for_test(&hello, "test-build").wire_stop,
            "a daemon that advertises the wire stop"
        );
        hello.capabilities = None;
        assert!(
            !classify_handshake_for_test(&hello, "test-build").wire_stop,
            "a daemon that advertises nothing withholds it"
        );
    }

    /// Scenario (issue #1073, PRD #1790 review R10): the wire stop's outcomes
    /// in the app's words. A stop the daemon accepted but was not seen to
    /// finish is never reported as stopped, and a refusal reads as the TUI's:
    /// the daemon's summary, one line per agent, and the CLI's `--force`.
    #[test]
    fn the_wire_stop_reports_what_it_saw() {
        use dot_agent_deck::daemon_protocol::{StopDaemonRefusal, StopRefusalReason};
        use dot_agent_deck::daemon_stop::{StopError, WireStopOutcome};
        assert_eq!(
            crate::wire_stop_message(Ok(WireStopOutcome::Stopped)).unwrap(),
            "Daemon stopped gracefully."
        );
        let pending = crate::wire_stop_message(Ok(WireStopOutcome::AcceptedNotConfirmed)).unwrap();
        assert!(!pending.contains("stopped"), "{pending}");
        assert!(pending.contains("still shutting down"), "{pending}");
        let refusal = |reason, agent_ids: Vec<&str>| {
            StopError::Refused(Box::new(StopDaemonRefusal {
                reason,
                roles: Vec::new(),
                agent_ids: agent_ids.into_iter().map(str::to_string).collect(),
                message: "pass --force".into(),
                summary: "pass --force".into(),
                forecast: Vec::new(),
            }))
        };
        let agents =
            crate::wire_stop_message(Err(refusal(StopRefusalReason::LiveAgents, vec!["1", "2"])))
                .unwrap_err();
        let none = dot_agent_deck::interrupted_work::FORECAST_NONE;
        assert_eq!(
            agents,
            format!(
                "pass --force\n1 — {none}\n2 — {none}\n{}",
                dot_agent_deck::daemon_stop::STOP_ANYWAY_HINT
            )
        );
        let roles = crate::wire_stop_message(Err(refusal(
            StopRefusalReason::LiveOrchestrations,
            vec!["1"],
        )))
        .unwrap_err();
        assert!(
            roles.ends_with(dot_agent_deck::daemon_stop::STOP_ANYWAY_HINT),
            "{roles}"
        );
    }

    /// Scenario: two real daemons — the local deck and a remote row routed to
    /// the second — are observed under **All Decks**, and each already runs
    /// one agent. A plain-agent start aimed at the remote row's wire id lands
    /// on that deck: its registry lists the new agent under the id the action
    /// returned, with the requested name; the local deck's registry is exactly
    /// what it was; and the direct refresh of the target lists the agent under
    /// the target's own deck id.
    ///
    /// **What it fails against.** The `StartAgent` arm this replaced reached
    /// its daemon through `trusted_daemon()`, and All Decks resolves to the
    /// local deck (#1083) — so the agent landed on `local`, which is a real
    /// daemon here and would list it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_start_aimed_at_another_deck_under_all_decks_lands_on_that_deck() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("m3-land-local");
        let remote = RealDeck::start("m3-land-remote");
        let local_agent = local.spawn_agent("pane-local");
        let remote_agent = remote.spawn_agent("pane-remote");
        let (settings, remote_endpoint) = all_decks_with_one_remote_row("build-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        state
            .tunnels
            .insert_route(
                &remote_endpoint,
                remote.endpoint.as_local().expect("local socket").path(),
            )
            .await;
        let remote_wire = deck_wire_id(&remote_endpoint);

        let started =
            crate::start_agent_action(&state, &remote_wire, plain_start("m3-started")).await;
        let refreshed = match &started {
            Ok(started) => crate::target_deck_snapshot(&state.daemon, &started.scope).await,
            Err(_) => None,
        };

        // Read both registries and let go of the PTY children BEFORE asserting,
        // so a failing run still cleans up.
        let on_local = named_records(&local);
        let on_remote = named_records(&remote);
        local.shutdown();
        remote.shutdown();

        let started = started.expect("the targeted deck accepts the start");
        assert_eq!(
            started.scope.identity(),
            remote_endpoint.identity(),
            "the action captured the deck it was aimed at, not the selected one"
        );
        assert!(
            on_remote.contains(&(started.agent_id.clone(), Some("m3-started".to_string()))),
            "the targeted deck lists the new agent under the returned id: {on_remote:?}"
        );
        assert_eq!(
            on_remote.len(),
            2,
            "the remote deck's own agent plus the new one"
        );
        assert!(on_remote.iter().any(|(id, _)| *id == remote_agent));
        assert_eq!(
            on_local,
            vec![(local_agent, None)],
            "the local deck — the one All Decks resolves to — gains nothing"
        );

        let refreshed = refreshed.expect("the fleet did not move, so the target is refreshed");
        assert_eq!(refreshed.connection.status, ConnectionStatus::Connected);
        assert_eq!(
            refreshed.connection.deck_id, remote_wire,
            "the direct refresh is the TARGET deck's snapshot, not the selected deck's"
        );
        assert!(
            refreshed
                .agents
                .iter()
                .any(|agent| agent.id == started.agent_id),
            "and it already lists the new agent"
        );
    }

    /// Scenario: the same two real daemons under **All Decks**. A start aimed
    /// at a deck id the app has never observed is refused with
    /// `DeckScope::resolve`'s error. The remote row is then removed from the
    /// document — its deck leaves the fleet, the way a disconnected or deleted
    /// deck does mid-flow — and a start aimed at its previously valid id is
    /// refused the same way. Neither daemon gains an agent either time.
    ///
    /// **What it fails against.** Any fallback to the selection: under All
    /// Decks that is the local deck, a real daemon here that would list the
    /// agent. The removed deck's route is deliberately left in the tunnel map,
    /// so a retarget to it would reach a live daemon too.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_start_aimed_at_a_deck_the_app_is_not_observing_starts_nothing_anywhere() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("m3-refuse-local");
        let remote = RealDeck::start("m3-refuse-remote");
        let (settings, remote_endpoint) = all_decks_with_one_remote_row("build-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        state
            .tunnels
            .insert_route(
                &remote_endpoint,
                remote.endpoint.as_local().expect("local socket").path(),
            )
            .await;
        let remote_wire = deck_wire_id(&remote_endpoint);

        let unknown =
            crate::start_agent_action(&state, "deck-ffffffffffffffff", plain_start("m3-unknown"))
                .await;

        // The row goes; the local deck and All Decks stay.
        let without_row = crate::settings::DesktopSettings {
            endpoints: Some(crate::settings::EndpointSettings {
                remote: Vec::new(),
                selection: crate::settings::Selection::All,
            }),
            ..crate::settings::DesktopSettings::default()
        };
        let _local_deck_again = apply_all_decks_over(&local, &without_row);
        let departed =
            crate::start_agent_action(&state, &remote_wire, plain_start("m3-departed")).await;

        let on_local = named_records(&local);
        let on_remote = named_records(&remote);
        local.shutdown();
        remote.shutdown();

        for (case, outcome) in [("an unknown id", unknown), ("a departed deck", departed)] {
            let error = match outcome {
                Ok(started) => panic!(
                    "{case}: a start must not resolve, yet agent {} started",
                    started.agent_id
                ),
                Err(error) => error,
            };
            assert!(
                error.contains("that daemon is not one this app is observing"),
                "{case}: refused with DeckScope::resolve's error, got: {error}"
            );
        }
        assert!(
            on_local.is_empty(),
            "nothing fell back to the local deck: {on_local:?}"
        );
        assert!(
            on_remote.is_empty(),
            "and nothing was retargeted to the departed deck: {on_remote:?}"
        );
    }

    /// Issue #1044. Scenario: an orchestration launch names its run with a
    /// terminal escape, or with a bidi override that would reverse the tab's
    /// text. It is refused with the launch's own sentence before any deck is
    /// contacted, so the name cannot reach a tab it could not be drawn in.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_orchestration_launch_with_an_unusable_run_name_is_refused_before_any_deck() {
        let state = crate::terminal::DesktopState::default();
        for title in ["run\u{1b}[2J", "deploy\u{202e}er"] {
            let request = crate::StartOrchestrationRequest {
                path: "/nonexistent-1044".into(),
                orchestration: "review".into(),
                display_title: Some(title.into()),
                config_revision: None,
                rows: Some(24),
                cols: Some(80),
            };
            let Err(refused) =
                crate::start_orchestration_action(&state, "deck-00000000000000ff", request).await
            else {
                panic!("a run name of {title:?} must be refused");
            };
            assert_eq!(
                refused.message(),
                "the run name is invalid, oversized, or contains control characters"
            );
        }
        assert_eq!(state.daemon.handshake_count(), 0, "no deck was contacted");
    }

    /// Scenario (#1083): the local deck is a real daemon running one agent,
    /// and **All Decks** is selected. The selected-deck link
    /// (`trusted_daemon`, which a project-commands review naming no deck
    /// uses) is refused with the "Select a deck" sentence; the app performs no
    /// handshake and holds no link, and the local deck's registry is exactly
    /// what it was. The selected-deck snapshot it is still sent is marked
    /// `all_decks`. As a control, the same link with the local deck selected
    /// does reach that daemon, which is what makes "no handshake" mean
    /// something, and its snapshot is not marked.
    ///
    /// **What it fails against.** `trusted_daemon` resolving the selection
    /// through `DeckScope::selected()`, where All Decks is the local deck.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_selected_deck_link_under_all_decks_never_reaches_the_local_deck() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("1083-all-local");
        let local_agent = local.spawn_agent("pane-local");
        let (settings, _remote) = all_decks_with_one_remote_row("build-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();

        let linked = trusted_daemon(&state.daemon).await.map(|_| ());
        let handshakes_under_all = state.daemon.handshake_count();
        let held_under_all = state.daemon.held().await;
        let on_local = named_records(&local);
        // Taken after the counts above, since a snapshot does contact the deck.
        let snapshot_under_all = get_snapshot(&state.daemon).await;

        let mut only_local = settings.clone();
        only_local
            .endpoints
            .as_mut()
            .expect("built with an [endpoints] section")
            .selection = crate::settings::Selection::Local;
        crate::dto::apply_settings_selection(&only_local);
        let control = trusted_daemon(&state.daemon).await.map(|_| ());
        let handshakes_under_local = state.daemon.handshake_count();
        let snapshot_under_local = get_snapshot(&state.daemon).await;
        local.shutdown();

        assert_eq!(
            linked,
            Err(crate::dto::ALL_DECKS_NEEDS_ONE_DECK.to_string()),
            "the selected-deck link is refused under All Decks"
        );
        assert_eq!(
            handshakes_under_all, 0,
            "no deck was contacted under All Decks"
        );
        assert_eq!(held_under_all, 0, "and no link is held for one");
        assert_eq!(
            on_local,
            vec![(local_agent, None)],
            "the local deck — the one All Decks resolves to — gains nothing"
        );
        assert_eq!(
            control,
            Ok(()),
            "with the local deck selected the link is made"
        );
        assert!(
            handshakes_under_local > 0,
            "control: with the local deck selected the same link reaches it"
        );
        assert!(
            snapshot_under_all.all_decks,
            "the local deck's snapshot under All Decks says so, so the webview does not render it"
        );
        assert_eq!(
            snapshot_under_all.connection.status,
            ConnectionStatus::Connected
        );
        assert!(!snapshot_under_local.all_decks);
    }

    /// The ids a real registry still lists as live.
    #[cfg(unix)]
    fn live_ids(deck: &RealDeck) -> Vec<String> {
        deck.registry
            .agent_records()
            .into_iter()
            .map(|record| record.id)
            .collect()
    }

    /// Scenario (PRD #1223 U4): two real daemons under **All Decks**, each
    /// running one agent — and, because each registry mints from its own
    /// counter, both agents are id `1`. A stop aimed at the remote row's wire
    /// id stops the REMOTE deck's agent and leaves the local deck's namesake
    /// running. A stop aimed at a deck id the app has never observed is refused
    /// with `DeckScope::resolve`'s error and stops nothing on either deck.
    ///
    /// **What it fails against.** `StopAgent` resolved `DeckScope::selected()`,
    /// and All Decks resolves to the local deck (#1083) — so the local `1`
    /// was stopped instead, and the agent the user started on the other deck
    /// from the overview could not be stopped at all without switching.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_stop_aimed_at_another_deck_under_all_decks_stops_that_decks_agent() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("u4-stop-local");
        let remote = RealDeck::start("u4-stop-remote");
        let local_agent = local.spawn_agent("pane-local");
        let remote_agent = remote.spawn_agent("pane-remote");
        assert_eq!(
            local_agent, remote_agent,
            "the two registries mint the same first id"
        );
        let (settings, remote_endpoint) = all_decks_with_one_remote_row("build-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        state
            .tunnels
            .insert_route(
                &remote_endpoint,
                remote.endpoint.as_local().expect("local socket").path(),
            )
            .await;
        let remote_wire = deck_wire_id(&remote_endpoint);

        let incarnation = remote.incarnation();
        let unknown = crate::stop_agent_action(
            &state,
            "deck-ffffffffffffffff",
            &remote_agent,
            &incarnation,
            false,
        )
        .await;
        let after_unknown = (live_ids(&local), live_ids(&remote));
        let stopped =
            crate::stop_agent_action(&state, &remote_wire, &remote_agent, &incarnation, false)
                .await;
        let on_local = live_ids(&local);
        let on_remote = live_ids(&remote);
        local.shutdown();
        remote.shutdown();

        let error = unknown.expect_err("an unobserved deck id is refused");
        assert!(
            error.contains("that daemon is not one this app is observing"),
            "refused with DeckScope::resolve's error, got: {error}"
        );
        assert_eq!(
            after_unknown,
            (vec![local_agent.clone()], vec![remote_agent.clone()]),
            "the refused stop stopped nothing on either deck"
        );
        let scope = stopped.expect("the targeted deck accepts the stop");
        assert_eq!(scope.identity(), remote_endpoint.identity());
        assert!(
            on_remote.is_empty(),
            "the remote deck's agent is stopped: {on_remote:?}"
        );
        assert_eq!(
            on_local,
            vec![local_agent],
            "the local deck's namesake — the one All Decks resolves to — keeps running"
        );
    }

    /// Scenario (PRD #1223 U4): the remote deck runs two roles of one
    /// orchestration and one unrelated agent, and the local deck one agent.
    /// Closing the orchestration from the overview under **All Decks** stops
    /// both roles on the remote deck, reports nothing unconfirmed, and leaves
    /// the unrelated agent and the local deck alone. The same close aimed at
    /// an unobserved deck id is refused with the resolve error and stops
    /// nothing.
    #[cfg(unix)]
    #[tokio::test]
    async fn closing_an_orchestration_stops_every_listed_role_on_its_deck() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("u4-close-local");
        let remote = RealDeck::start("u4-close-remote");
        let local_agent = local.spawn_agent("pane-local");
        let planner = remote.spawn_agent("pane-planner");
        let builder = remote.spawn_agent("pane-builder");
        let bystander = remote.spawn_agent("pane-bystander");
        let (settings, remote_endpoint) = all_decks_with_one_remote_row("build-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        state
            .tunnels
            .insert_route(
                &remote_endpoint,
                remote.endpoint.as_local().expect("local socket").path(),
            )
            .await;
        let remote_wire = deck_wire_id(&remote_endpoint);
        let roles = vec![
            crate::dto::StopOrchestrationRole {
                agent_id: planner.clone(),
                name: "planner".into(),
                incarnation: remote.incarnation(),
            },
            crate::dto::StopOrchestrationRole {
                agent_id: builder.clone(),
                name: "builder".into(),
                incarnation: remote.incarnation(),
            },
        ];

        let (unknown_scope, unknown) =
            crate::stop_orchestration_action(&state, "deck-ffffffffffffffff", &roles, false).await;
        let after_unknown = live_ids(&remote).len();
        let (scope, closed) =
            crate::stop_orchestration_action(&state, &remote_wire, &roles, false).await;
        let on_local = live_ids(&local);
        let on_remote = live_ids(&remote);
        local.shutdown();
        remote.shutdown();

        assert!(unknown_scope.is_none());
        let failure = unknown.expect_err("an unobserved deck id is refused");
        assert!(
            failure
                .message
                .contains("that daemon is not one this app is observing"),
            "{}",
            failure.message
        );
        assert!(
            failure.unconfirmed_stops.is_empty(),
            "nothing was asked, so nothing is unconfirmed"
        );
        assert_eq!(after_unknown, 3, "the refused close stopped nothing");
        closed.expect("every role's stop is confirmed");
        assert_eq!(
            scope.expect("the deck resolved").identity(),
            remote_endpoint.identity()
        );
        assert_eq!(
            on_remote,
            vec![bystander],
            "both roles stopped, the unrelated agent did not"
        );
        assert_eq!(
            on_local,
            vec![local_agent],
            "and the local deck is untouched"
        );
    }

    // -----------------------------------------------------------------------
    // PRD #1223 M4 — the New agent dialog's two deck-targeted queries, against
    // the same two-deck All Decks fleet the M3 start tests use.
    // -----------------------------------------------------------------------

    /// A deck from before PRD #1223: it answers `Hello` compatibly, advertising
    /// every capability this build knows EXCEPT the two new queries, and
    /// refuses any other request as an unknown variant — what an older
    /// daemon's decoder does. It counts what it refused, so a test can assert
    /// the desktop never sent a query the deck did not advertise.
    ///
    /// [`Self::withholding`] names a different set to leave out — M7's
    /// `authoring-kind`, for a deck that lists directories and answers options
    /// but cannot compose a seed.
    ///
    /// A plain `UnixListener` for `scripted_daemon`'s reason, and reached as a
    /// REMOTE row: a local deck's inode must pass the owner-only trust check,
    /// which a plain bind does not arrange, and a remote row's transport is the
    /// forwarded socket `insert_route` names.
    #[cfg(unix)]
    struct OlderDeck {
        dir: std::path::PathBuf,
        socket: std::path::PathBuf,
        refused: Arc<AtomicUsize>,
        server: tokio::task::JoinHandle<()>,
    }

    #[cfg(unix)]
    impl OlderDeck {
        fn start(tag: &str) -> Self {
            use dot_agent_deck::daemon_protocol::{CAP_LIST_DIRECTORIES, CAP_NEW_AGENT_OPTIONS};
            Self::withholding(tag, &[CAP_LIST_DIRECTORIES, CAP_NEW_AGENT_OPTIONS])
        }

        fn withholding(tag: &str, withheld: &'static [&'static str]) -> Self {
            use dot_agent_deck::daemon_protocol::{
                DAEMON_CAPABILITIES, KIND_REQ, KIND_RESP, read_frame, write_frame,
            };
            let (dir, socket) = scratch_socket(tag);
            let listener = tokio::net::UnixListener::bind(&socket).expect("bind the older deck");
            let refused = Arc::new(AtomicUsize::new(0));
            let server = {
                let refused = Arc::clone(&refused);
                tokio::spawn(async move {
                    while let Ok((stream, _peer)) = listener.accept().await {
                        let (mut reader, mut writer) = stream.into_split();
                        let Ok(Some((KIND_REQ, payload))) = read_frame(&mut reader).await else {
                            continue;
                        };
                        let request: serde_json::Value =
                            serde_json::from_slice(&payload).unwrap_or_default();
                        let response = if request["op"] == "hello" {
                            let mut reply = AttachResponse::hello(PROTOCOL_VERSION)
                                .with_running_agents(RunningAgentsSummary::default());
                            reply.capabilities = Some(
                                DAEMON_CAPABILITIES
                                    .iter()
                                    .filter(|cap| !withheld.contains(cap))
                                    .map(|cap| (*cap).to_string())
                                    .collect(),
                            );
                            reply
                        } else {
                            refused.fetch_add(1, Ordering::SeqCst);
                            AttachResponse::err("malformed request: unknown variant")
                        };
                        let encoded = serde_json::to_vec(&response).expect("serialize the reply");
                        let _ = write_frame(&mut writer, KIND_RESP, &encoded).await;
                    }
                })
            };
            Self {
                dir,
                socket,
                refused,
                server,
            }
        }

        fn shutdown(self) {
            self.server.abort();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A directory holding `alpha/` (ordinary), `beta/` (a project: it holds a
    /// regular `.dot-agent-deck.toml`) and `.hidden/`, under `root`. Returns the
    /// tree's canonical path, which is the spelling a daemon answers with.
    #[cfg(unix)]
    fn listing_tree(root: &std::path::Path) -> std::path::PathBuf {
        let tree = root.join("tree");
        for dir in ["alpha", "beta", ".hidden"] {
            std::fs::create_dir_all(tree.join(dir)).expect("create a fixture directory");
        }
        std::fs::write(tree.join("beta").join(".dot-agent-deck.toml"), "")
            .expect("mark beta as a project");
        std::fs::canonicalize(&tree).expect("canonicalize the fixture tree")
    }

    /// Point the deck host's configuration at a test-owned `config.toml` — the
    /// production `DOT_AGENT_DECK_CONFIG` seam the daemon's `new-agent-options`
    /// reads — so the answer carries a `default_command` only this test wrote.
    #[cfg(unix)]
    fn configure_default_command(root: &std::path::Path, command: &str) {
        let config = root.join("config.toml");
        std::fs::write(&config, format!("default_command = {command:?}\n"))
            .expect("write the deck's config");
        // SAFETY: under nextest this test owns its process; see the M3 section.
        unsafe { std::env::set_var("DOT_AGENT_DECK_CONFIG", &config) };
    }

    /// Scenario: two real daemons under **All Decks** — the local deck, which
    /// the selection resolves to, and a remote row routed to the second. The
    /// local daemon is then killed, so anything that reached it would fail.
    /// The dialog's listing query aimed at the remote row's wire id answers
    /// from that deck: the fixture tree's canonical path and parent, its two
    /// visible subdirectories sorted, with the project marked and the hidden
    /// directory skipped. Its options query answers with the `default_command`
    /// the deck host's config names and the registry in order. A missing path
    /// comes back as the daemon's own `unresolved` refusal, and an id the app
    /// is not observing is refused by `DeckScope::resolve` for both queries.
    ///
    /// **What it fails against.** Any read of the selection: All Decks resolves
    /// to the local deck, which answers nothing here.
    #[cfg(unix)]
    #[tokio::test]
    async fn new_agent_queries_aimed_at_another_deck_under_all_decks_answer_from_that_deck() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("m4-ask-local");
        let remote = RealDeck::start("m4-ask-remote");
        let tree = listing_tree(&remote.dir);
        configure_default_command(&remote.dir, "remote-default --flag");
        let (settings, remote_endpoint) = all_decks_with_one_remote_row("build-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        local.kill_server();
        let state = crate::terminal::DesktopState::default();
        state
            .tunnels
            .insert_route(
                &remote_endpoint,
                remote.endpoint.as_local().expect("local socket").path(),
            )
            .await;
        let remote_wire = deck_wire_id(&remote_endpoint);
        let local_wire = deck_wire_id(&local.endpoint);
        let tree_text = tree.to_str().expect("a UTF-8 fixture path").to_string();

        let listing = crate::list_directories_on(
            &state,
            &remote_wire,
            Some(tree_text.clone()),
            Default::default(),
        )
        .await;
        let options = crate::new_agent_options_on(&state, &remote_wire).await;
        let missing = crate::list_directories_on(
            &state,
            &remote_wire,
            Some(format!("{tree_text}/no-such-directory")),
            Default::default(),
        )
        .await;
        let from_local =
            crate::list_directories_on(&state, &local_wire, None, Default::default()).await;
        let unknown_listing =
            crate::list_directories_on(&state, "deck-ffffffffffffffff", None, Default::default())
                .await;
        let unknown_options = crate::new_agent_options_on(&state, "deck-ffffffffffffffff").await;

        local.shutdown();
        remote.shutdown();

        match listing.expect("the targeted deck lists the directory") {
            crate::dto::DesktopDirectoryListing::Listing {
                path,
                parent,
                entries,
                truncated,
                ..
            } => {
                assert_eq!(path, tree_text, "the daemon's canonical spelling");
                assert_eq!(
                    parent.as_deref(),
                    tree.parent().and_then(|parent| parent.to_str()),
                    "the parent the daemon computed"
                );
                let seen: Vec<(String, String, bool)> = entries
                    .into_iter()
                    .map(|entry| (entry.display_name, entry.path, entry.is_project))
                    .collect();
                assert_eq!(
                    seen,
                    vec![
                        ("alpha".to_string(), format!("{tree_text}/alpha"), false),
                        ("beta".to_string(), format!("{tree_text}/beta"), true),
                    ],
                    "visible subdirectories only, sorted, the project marked"
                );
                assert!(!truncated);
            }
            other => panic!("the deck supports the verb, got {other:?}"),
        }
        match options.expect("the targeted deck answers its options") {
            crate::dto::DesktopNewAgentOptions::Deck {
                default_command,
                agents,
                authoring_kinds,
                last_command,
                ask_command,
                ..
            } => {
                assert_eq!(default_command.as_deref(), Some("remote-default --flag"));
                assert_eq!(
                    ask_command, "remote-default --flag",
                    "Ask your agent offers the targeted deck's own default"
                );
                assert_eq!(
                    agents
                        .iter()
                        .map(|agent| agent.id.as_str())
                        .collect::<Vec<_>>(),
                    vec!["claude", "opencode", "pi", "codex", "devin", "agy"],
                    "the deck's own registry, in order"
                );
                assert!(!authoring_kinds.is_empty());
                assert_eq!(last_command, None, "nothing was started from this app");
            }
            other => panic!("the deck supports the query, got {other:?}"),
        }
        let missing = missing.expect_err("a missing directory is refused");
        assert!(
            missing.contains("unresolved"),
            "the daemon's own refusal code reaches the dialog: {missing}"
        );
        assert!(
            from_local.is_err(),
            "fixture: the local deck — where the selection points — answers nothing"
        );
        for (query, outcome) in [
            ("listing", unknown_listing.map(|_| ())),
            ("options", unknown_options.map(|_| ())),
        ] {
            let error = outcome.expect_err("an unobserved deck is refused");
            assert!(
                error.contains("that daemon is not one this app is observing"),
                "{query}: refused with DeckScope::resolve's error, got: {error}"
            );
        }
    }

    /// Scenario: under **All Decks**, the remote row is a deck from before PRD
    /// #1223 and the local deck is a current real daemon. A plain `cat` agent
    /// is started on the local deck first. The listing query aimed at the older
    /// deck answers "unsupported" — with no path and with a typed one — and so
    /// does its options query, which carries this app's compiled registry and
    /// no last command; the older deck receives no request it did not
    /// advertise. The same two queries aimed at the local deck answer from it,
    /// and its options carry `cat` as the last command.
    ///
    /// **What it fails against.** A query that reached the selected (local)
    /// deck would answer "supported" for the older row; a last command kept
    /// globally would show `cat` on the older deck too.
    #[cfg(unix)]
    #[tokio::test]
    async fn new_agent_queries_on_an_older_deck_answer_unsupported_and_send_nothing() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("m4-old-local");
        let older = OlderDeck::start("m4-old-remote");
        let tree = listing_tree(&local.dir);
        let (settings, remote_endpoint) = all_decks_with_one_remote_row("old-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        state
            .tunnels
            .insert_route(&remote_endpoint, &older.socket)
            .await;
        let older_wire = deck_wire_id(&remote_endpoint);
        let local_wire = deck_wire_id(&local.endpoint);

        let started = crate::start_agent_action(&state, &local_wire, plain_start("m4-last")).await;
        let listing =
            crate::list_directories_on(&state, &older_wire, None, Default::default()).await;
        let typed =
            crate::list_directories_on(&state, &older_wire, Some("/".into()), Default::default())
                .await;
        let options = crate::new_agent_options_on(&state, &older_wire).await;
        let local_listing = crate::list_directories_on(
            &state,
            &local_wire,
            Some(tree.to_str().expect("UTF-8").to_string()),
            Default::default(),
        )
        .await;
        let local_options = crate::new_agent_options_on(&state, &local_wire).await;
        let refused = older.refused.load(Ordering::SeqCst);

        local.shutdown();
        older.shutdown();

        started.expect("fixture: the local deck accepts the start");
        for (query, outcome) in [("no path", listing), ("a typed path", typed)] {
            assert!(
                matches!(
                    outcome,
                    Ok(crate::dto::DesktopDirectoryListing::Unsupported)
                ),
                "{query}: an older deck's listing is unsupported, got {outcome:?}"
            );
        }
        match options.expect("an older deck is not an error") {
            crate::dto::DesktopNewAgentOptions::Unsupported {
                desktop_agents,
                last_command,
                ..
            } => {
                assert_eq!(
                    desktop_agents
                        .iter()
                        .map(|agent| agent.id.as_str())
                        .collect::<Vec<_>>(),
                    vec!["claude", "opencode", "pi", "codex", "devin", "agy"],
                    "this app's compiled registry is the fallback"
                );
                assert_eq!(
                    last_command, None,
                    "the local deck's last command is not this deck's"
                );
            }
            other => panic!("the older deck does not advertise the query, got {other:?}"),
        }
        assert_eq!(
            refused, 0,
            "neither query was sent to a deck that did not advertise it"
        );
        assert!(
            matches!(
                local_listing,
                Ok(crate::dto::DesktopDirectoryListing::Listing { .. })
            ),
            "the current deck lists: {local_listing:?}"
        );
        match local_options.expect("the local deck answers") {
            crate::dto::DesktopNewAgentOptions::Deck { last_command, .. } => {
                assert_eq!(last_command.as_deref(), Some("cat"));
            }
            other => panic!("the local deck supports the query, got {other:?}"),
        }
    }

    /// Scenario: issue #1240's listing options, aimed under **All Decks** at a
    /// remote row that is a current real daemon. Show hidden plus symlinks
    /// lists the fixture's hidden directory and its symlink — by the link's
    /// canonical target, marked — beside the ordinary two, and a filter keeps
    /// only the names that match it, case-insensitively.
    #[cfg(unix)]
    #[tokio::test]
    async fn listing_options_are_honoured_by_a_deck_that_advertises_them() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("i1240-local");
        let remote = RealDeck::start("i1240-remote");
        let tree = listing_tree(&remote.dir);
        let outside = remote.dir.join("outside");
        std::fs::create_dir_all(&outside).expect("create the link's target");
        let outside = std::fs::canonicalize(&outside).expect("canonicalize the link's target");
        std::os::unix::fs::symlink(&outside, tree.join("link")).expect("create the symlink");
        let (settings, remote_endpoint) = all_decks_with_one_remote_row("build-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        state
            .tunnels
            .insert_route(
                &remote_endpoint,
                remote.endpoint.as_local().expect("local socket").path(),
            )
            .await;
        let remote_wire = deck_wire_id(&remote_endpoint);
        let tree_text = tree.to_str().expect("a UTF-8 fixture path").to_string();

        let widened = crate::list_directories_on(
            &state,
            &remote_wire,
            Some(tree_text.clone()),
            crate::dto::DesktopListingOptions {
                include_hidden: true,
                include_symlinks: true,
                filter: None,
            },
        )
        .await;
        let filtered = crate::list_directories_on(
            &state,
            &remote_wire,
            Some(tree_text.clone()),
            crate::dto::DesktopListingOptions {
                filter: Some("ALP".into()),
                ..Default::default()
            },
        )
        .await;

        local.shutdown();
        remote.shutdown();

        let entries = |listing: Result<crate::dto::DesktopDirectoryListing, String>| match listing
            .expect("the current deck lists")
        {
            crate::dto::DesktopDirectoryListing::Listing { entries, .. } => entries
                .into_iter()
                .map(|entry| (entry.display_name, entry.path, entry.is_symlink))
                .collect::<Vec<_>>(),
            other => panic!("the current deck supports the verb, got {other:?}"),
        };
        assert_eq!(
            entries(widened),
            vec![
                (".hidden".to_string(), format!("{tree_text}/.hidden"), false),
                ("alpha".to_string(), format!("{tree_text}/alpha"), false),
                ("beta".to_string(), format!("{tree_text}/beta"), false),
                (
                    "link".to_string(),
                    outside.to_str().expect("UTF-8").to_string(),
                    true
                ),
            ],
            "hidden and symlinked directories, the link by its target"
        );
        assert_eq!(
            entries(filtered),
            vec![("alpha".to_string(), format!("{tree_text}/alpha"), false)],
            "the deck applied the filter"
        );
    }

    /// Scenario: under **All Decks**, the remote row is a deck from the release
    /// before issue #1240 — it lists directories but does not advertise
    /// `list-directories-options`. Listing options aimed at it are refused in
    /// the dialog's own sentence, rather than read as a deck that cannot list
    /// at all, and nothing reaches that deck, which would have dropped them and
    /// answered an unfiltered listing.
    #[cfg(unix)]
    #[tokio::test]
    async fn listing_options_are_not_sent_to_a_deck_that_does_not_advertise_them() {
        use dot_agent_deck::daemon_protocol::CAP_LIST_DIRECTORIES_OPTIONS;
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("i1240-old-local");
        let older = OlderDeck::withholding("i1240-old-remote", &[CAP_LIST_DIRECTORIES_OPTIONS]);
        let (settings, remote_endpoint) = all_decks_with_one_remote_row("old-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        state
            .tunnels
            .insert_route(&remote_endpoint, &older.socket)
            .await;
        let older_wire = deck_wire_id(&remote_endpoint);

        let mut outcomes = Vec::new();
        for options in [
            crate::dto::DesktopListingOptions {
                include_hidden: true,
                ..Default::default()
            },
            crate::dto::DesktopListingOptions {
                include_symlinks: true,
                ..Default::default()
            },
            crate::dto::DesktopListingOptions {
                filter: Some("needle".into()),
                ..Default::default()
            },
        ] {
            outcomes.push(crate::list_directories_on(&state, &older_wire, None, options).await);
        }
        let refused = older.refused.load(Ordering::SeqCst);

        local.shutdown();
        older.shutdown();

        for outcome in outcomes {
            assert_eq!(
                outcome.expect_err("options a deck cannot honour are refused"),
                crate::LISTING_OPTIONS_UNSUPPORTED
            );
        }
        assert_eq!(refused, 0, "nothing was sent to the older deck");
    }

    // -----------------------------------------------------------------------
    // Issue #1540 — the New agent dialog's last command is the deck's own.
    // -----------------------------------------------------------------------

    /// A deck from the release before issue #1540: it starts agents and answers
    /// the New agent options, but does not advertise `last-command`, so it
    /// keeps no last command and answers none. Every request after the
    /// handshake is kept, so a test can read what the app sent it. A start
    /// whose `display_name` is [`PreLastCommandDeck::REFUSED_NAME`] is refused.
    #[cfg(unix)]
    struct PreLastCommandDeck {
        dir: std::path::PathBuf,
        socket: std::path::PathBuf,
        requests: Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
        server: tokio::task::JoinHandle<()>,
    }

    #[cfg(unix)]
    impl PreLastCommandDeck {
        const REFUSED_NAME: &'static str = "i1540-refused";

        fn start(tag: &str) -> Self {
            use dot_agent_deck::daemon_protocol::{
                CAP_LAST_COMMAND, DAEMON_CAPABILITIES, KIND_REQ, KIND_RESP, read_frame, write_frame,
            };
            use dot_agent_deck::new_agent_options::NewAgentOptions;
            let (dir, socket) = scratch_socket(tag);
            let listener =
                tokio::net::UnixListener::bind(&socket).expect("bind the pre-#1540 deck");
            let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
            let server = {
                let requests = Arc::clone(&requests);
                tokio::spawn(async move {
                    let mut minted = 0u32;
                    while let Ok((stream, _peer)) = listener.accept().await {
                        let (mut reader, mut writer) = stream.into_split();
                        // A gate's `Hello { follow_on: true }` is followed by
                        // one more request on this connection (PRD #1666 part 2).
                        let mut follow_on = true;
                        while std::mem::take(&mut follow_on) {
                            let Ok(Some((KIND_REQ, payload))) = read_frame(&mut reader).await
                            else {
                                break;
                            };
                            let request: serde_json::Value =
                                serde_json::from_slice(&payload).unwrap_or_default();
                            follow_on = request["op"] == "hello" && request["follow_on"] == true;
                            let response = match request["op"].as_str() {
                                Some("hello") => {
                                    let mut reply = AttachResponse::hello(PROTOCOL_VERSION)
                                        .with_running_agents(RunningAgentsSummary::default());
                                    reply.capabilities = Some(
                                        DAEMON_CAPABILITIES
                                            .iter()
                                            .filter(|cap| **cap != CAP_LAST_COMMAND)
                                            .map(|cap| (*cap).to_string())
                                            .collect(),
                                    );
                                    reply
                                }
                                Some("start-agent")
                                    if request["display_name"] == Self::REFUSED_NAME =>
                                {
                                    AttachResponse::err("start-agent: refused by the fixture")
                                }
                                Some("start-agent") => {
                                    minted += 1;
                                    AttachResponse::with_id(format!("pre-1540-{minted}"))
                                }
                                Some("new-agent-options") => {
                                    let mut reply = AttachResponse::ok();
                                    reply.new_agent_options = Some(NewAgentOptions {
                                        default_command: None,
                                        default_dir: None,
                                        agents: Vec::new(),
                                        authoring_kinds: vec!["schedule".into()],
                                        last_command: None,
                                        installed_agents: Vec::new(),
                                    });
                                    reply
                                }
                                _ => AttachResponse::err("malformed request: unknown variant"),
                            };
                            if request["op"] != "hello" {
                                requests
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .push(request);
                            }
                            let encoded =
                                serde_json::to_vec(&response).expect("serialize the reply");
                            let _ = write_frame(&mut writer, KIND_RESP, &encoded).await;
                        }
                    }
                })
            };
            Self {
                dir,
                socket,
                requests,
                server,
            }
        }

        fn requests(&self) -> Vec<serde_json::Value> {
            self.requests
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        }

        fn shutdown(self) {
            self.server.abort();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// The last command the New agent dialog would pre-fill for `deck_wire`,
    /// whichever shape of options the deck answered.
    #[cfg(unix)]
    async fn dialog_last_command(
        state: &crate::terminal::DesktopState,
        deck_wire: &str,
    ) -> Option<String> {
        match crate::new_agent_options_on(state, deck_wire)
            .await
            .expect("the deck answers its options")
        {
            crate::dto::DesktopNewAgentOptions::Deck { last_command, .. }
            | crate::dto::DesktopNewAgentOptions::Unsupported { last_command, .. } => last_command,
        }
    }

    /// Scenario: PRD #2905 — what What's new's Ask your agent offers on each
    /// deck, by the crate's rule. A real deck with nothing configured and
    /// nothing started offers Claude Code; after a shell is started there from
    /// the dialog it still does, though the shell is its last command; once
    /// the deck has a `default_command`, it offers that. An older deck, where
    /// the dialog started `codex`, offers that command.
    #[cfg(unix)]
    #[tokio::test]
    async fn ask_your_agent_is_offered_the_crates_command_not_the_last_shell() {
        async fn offered(
            state: &crate::terminal::DesktopState,
            deck_wire: &str,
        ) -> (Option<String>, String) {
            match crate::new_agent_options_on(state, deck_wire)
                .await
                .expect("the deck answers its options")
            {
                crate::dto::DesktopNewAgentOptions::Deck {
                    last_command,
                    ask_command,
                    ..
                }
                | crate::dto::DesktopNewAgentOptions::Unsupported {
                    last_command,
                    ask_command,
                    ..
                } => (last_command, ask_command),
            }
        }

        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("2905-ask-local");
        let older = PreLastCommandDeck::start("2905-ask-old");
        configure_default_command(&local.dir, "");
        let (settings, remote_endpoint) = all_decks_with_one_remote_row("old-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        state
            .tunnels
            .insert_route(&remote_endpoint, &older.socket)
            .await;
        let older_wire = deck_wire_id(&remote_endpoint);
        let local_wire = deck_wire_id(&local.endpoint);

        let nothing_started = offered(&state, &local_wire).await;
        let shell = crate::start_agent_action(
            &state,
            &local_wire,
            crate::StartAgentRequest {
                command: Some("sh".into()),
                ..plain_start("2905-shell")
            },
        )
        .await;
        let after_a_shell = offered(&state, &local_wire).await;
        let agent = crate::start_agent_action(
            &state,
            &older_wire,
            crate::StartAgentRequest {
                command: Some("codex --model gpt-5.6-sol".into()),
                ..plain_start("2905-agent")
            },
        )
        .await;
        let after_an_agent = offered(&state, &older_wire).await;
        configure_default_command(&local.dir, "opencode --model x");
        let configured = offered(&state, &local_wire).await;

        local.shutdown();
        older.shutdown();

        shell.expect("fixture: the local deck accepts the start");
        agent.expect("fixture: the older deck accepts the start");
        let offer = |last: Option<&str>, ask: &str| (last.map(String::from), ask.to_string());
        assert_eq!(nothing_started, offer(None, "claude"));
        assert_eq!(after_a_shell, offer(Some("sh"), "claude"));
        assert_eq!(
            after_an_agent,
            offer(
                Some("codex --model gpt-5.6-sol"),
                "codex --model gpt-5.6-sol"
            )
        );
        assert_eq!(configured, offer(Some("sh"), "opencode --model x"));
    }

    /// Scenario: two real, current daemons under **All Decks** — the local
    /// deck and a remote row routed to the second. The dialog starts `cat -u`
    /// on the remote deck and `cat -e` on the local one. Each deck's options
    /// then carry its own command, and this app holds no copy of either. A
    /// second app state over the same two decks — the app restarted — is
    /// offered the same two commands, each for its own deck.
    ///
    /// **What it fails against.** A dialog that still read the app's in-memory
    /// value would offer nothing after the restart; one that recorded it
    /// client-side as well would hold a copy; a value kept globally would
    /// offer one deck's command for the other.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_deck_that_keeps_the_last_command_offers_its_own_and_the_app_keeps_no_copy() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("i1540-keep-local");
        let remote = RealDeck::start("i1540-keep-remote");
        let (settings, remote_endpoint) = all_decks_with_one_remote_row("build-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let route = remote.endpoint.as_local().expect("local socket").path();
        let state = crate::terminal::DesktopState::default();
        state.tunnels.insert_route(&remote_endpoint, route).await;
        let remote_wire = deck_wire_id(&remote_endpoint);
        let local_wire = deck_wire_id(&local.endpoint);

        let on_remote = crate::start_agent_action(
            &state,
            &remote_wire,
            crate::StartAgentRequest {
                command: Some("cat -u".into()),
                ..plain_start("i1540-remote")
            },
        )
        .await;
        let on_local = crate::start_agent_action(
            &state,
            &local_wire,
            crate::StartAgentRequest {
                command: Some("cat -e".into()),
                ..plain_start("i1540-local")
            },
        )
        .await;
        let remote_offer = dialog_last_command(&state, &remote_wire).await;
        let local_offer = dialog_last_command(&state, &local_wire).await;
        let app_copies = (
            state.last_command(&remote_endpoint.identity()),
            state.last_command(&local.endpoint.identity()),
        );
        let restarted = crate::terminal::DesktopState::default();
        restarted
            .tunnels
            .insert_route(&remote_endpoint, route)
            .await;
        let remote_after_restart = dialog_last_command(&restarted, &remote_wire).await;
        let local_after_restart = dialog_last_command(&restarted, &local_wire).await;

        local.shutdown();
        remote.shutdown();

        on_remote.expect("fixture: the remote deck accepts the start");
        on_local.expect("fixture: the local deck accepts the start");
        assert_eq!(
            remote_offer.as_deref(),
            Some("cat -u"),
            "the remote deck's own"
        );
        assert_eq!(
            local_offer.as_deref(),
            Some("cat -e"),
            "the local deck's own"
        );
        assert_eq!(
            app_copies,
            (None, None),
            "a deck that keeps the last command leaves the app nothing to keep"
        );
        assert_eq!(remote_after_restart.as_deref(), Some("cat -u"));
        assert_eq!(local_after_restart.as_deref(), Some("cat -e"));
    }

    /// Scenario: under **All Decks**, the remote row is a deck from before
    /// issue #1540 and the local deck is a current real daemon. The dialog
    /// starts `codex --model gpt-5.6-sol` on the older deck, then a start
    /// there that the deck refuses. The older deck's options carry the
    /// accepted command from this app's memory — the refused one recorded
    /// nothing — and no start sent it was marked as a form start. The local
    /// deck, where nothing was started, is offered nothing, and an app
    /// restarted over the older deck is offered nothing either, because that
    /// value lived only in the app's memory.
    ///
    /// **What it fails against.** A dialog that read the older deck's answer
    /// for the value would offer nothing; one that recorded before the deck
    /// answered would offer the refused command; a value kept globally would
    /// offer the older deck's command on the local deck.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_deck_that_does_not_keep_the_last_command_falls_back_to_the_apps_memory_per_deck() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("i1540-old-local");
        let older = PreLastCommandDeck::start("i1540-old-remote");
        let (settings, remote_endpoint) = all_decks_with_one_remote_row("old-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        state
            .tunnels
            .insert_route(&remote_endpoint, &older.socket)
            .await;
        let older_wire = deck_wire_id(&remote_endpoint);
        let local_wire = deck_wire_id(&local.endpoint);

        let accepted = crate::start_agent_action(
            &state,
            &older_wire,
            crate::StartAgentRequest {
                command: Some("codex --model gpt-5.6-sol".into()),
                ..plain_start("i1540-accepted")
            },
        )
        .await;
        let refused = crate::start_agent_action(
            &state,
            &older_wire,
            crate::StartAgentRequest {
                command: Some("claude".into()),
                ..plain_start(PreLastCommandDeck::REFUSED_NAME)
            },
        )
        .await;
        let older_offer = dialog_last_command(&state, &older_wire).await;
        let local_offer = dialog_last_command(&state, &local_wire).await;
        let restarted = crate::terminal::DesktopState::default();
        restarted
            .tunnels
            .insert_route(&remote_endpoint, &older.socket)
            .await;
        let older_after_restart = dialog_last_command(&restarted, &older_wire).await;
        let sent = older.requests();

        local.shutdown();
        older.shutdown();

        accepted.expect("fixture: the older deck accepts the first start");
        assert!(
            refused.is_err(),
            "fixture: the older deck refuses the second start"
        );
        assert_eq!(
            older_offer.as_deref(),
            Some("codex --model gpt-5.6-sol"),
            "the accepted command, from the app's memory; the refused one recorded nothing"
        );
        assert_eq!(local_offer, None, "never another deck's command");
        assert_eq!(
            older_after_restart, None,
            "the in-memory value goes with the app"
        );
        let starts: Vec<_> = sent
            .iter()
            .filter(|request| request["op"] == "start-agent")
            .collect();
        assert_eq!(
            starts.len(),
            2,
            "both starts reached the older deck: {sent:?}"
        );
        for start in starts {
            assert!(
                start.get("remember_command").is_none(),
                "no start is marked for a deck that did not advertise it: {start}"
            );
        }
    }

    // -----------------------------------------------------------------------
    // PRD #1223 M7 — a deck-targeted AUTHORING start, against the same two-deck
    // All Decks fleet.
    // -----------------------------------------------------------------------

    /// An authoring start of `kind` in `cwd`, named `name`, running `cat` — a
    /// resolved command, as the dialog sends one.
    #[cfg(unix)]
    fn authoring_start(
        name: &str,
        kind: dot_agent_deck::authoring_seeds::AuthoringKind,
        cwd: &std::path::Path,
    ) -> crate::StartAgentRequest {
        crate::StartAgentRequest {
            cwd: Some(cwd.to_str().expect("a UTF-8 fixture path").to_string()),
            authoring_kind: Some(kind),
            ..plain_start(name)
        }
    }

    /// Scenario: two real daemons under **All Decks**, this machine's and a
    /// remote row's. The What's new form's start, aimed at this machine's
    /// deck with a list two releases long, starts the form's command there,
    /// in the folder the form chose (the stand-in logs its working
    /// directory), and the new pane's first inbox message is the crate's seed
    /// for the whole list. The same start aimed at the remote row is refused
    /// before any deck is asked, and the remote daemon gains nothing (PRD
    /// #2905).
    ///
    /// **What it fails against.** A What's new start allowed on another deck,
    /// a start that dropped the seed or delivered something else first, or
    /// one that ignored the form's command or directory.
    #[cfg(unix)]
    #[tokio::test]
    async fn whats_new_start_seeds_the_local_agent_with_the_whole_list_and_refuses_another_deck() {
        use std::os::unix::fs::PermissionsExt;
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("wn-ask-local");
        let remote = RealDeck::start("wn-ask-remote");
        let home = local.dir.join("home");
        std::fs::create_dir_all(&home).expect("create the test home");
        let home = std::fs::canonicalize(&home).expect("canonicalize the test home");
        let log = local.dir.join("ask-agent.log");
        let stand_in = local.dir.join("ask-agent.sh");
        std::fs::write(
            &stand_in,
            format!("#!/bin/sh\npwd >> '{}'\nexec cat\n", log.display()),
        )
        .expect("write the stand-in agent");
        std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755))
            .expect("make the stand-in executable");
        let (settings, remote_endpoint) = all_decks_with_one_remote_row("build-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        state
            .tunnels
            .insert_route(
                &remote_endpoint,
                remote.endpoint.as_local().expect("local socket").path(),
            )
            .await;
        let entries = dot_agent_deck::whats_new::entries::parse(
            r#"
[[release]]
version = "0.53.0"
[[release.entry]]
kind = "new"
text = "Schedules run on any deck."
page = "scheduling"

[[release]]
version = "0.52.0"
[[release.entry]]
kind = "removed"
text = "The old filter syntax is removed."
page = "dashboard"
instead = "the search box's filter chips"
"#,
        )
        .expect("a valid entries file");
        let running = dot_agent_deck::whats_new::parse_version("0.53.0").expect("a version");
        let notes = dot_agent_deck::whats_new::select(
            &entries,
            &dot_agent_deck::whats_new::Since::After(
                dot_agent_deck::whats_new::parse_version("0.51.0").expect("a version"),
            ),
            &running,
        );
        let shown: Vec<crate::whats_new::WhatsNewReleaseDto> = notes
            .iter()
            .map(|release| crate::whats_new::WhatsNewReleaseDto {
                version: release.version.to_string(),
                entries: release
                    .entries
                    .iter()
                    .map(crate::whats_new::WhatsNewEntryDto::from)
                    .collect(),
            })
            .collect();
        let seed = crate::whats_new::seed_for_shown(&entries, &running, &shown)
            .expect("the build's own list");
        let request = || crate::StartAgentRequest {
            command: Some(stand_in.to_str().expect("a UTF-8 path").to_string()),
            cwd: Some(home.to_str().expect("a UTF-8 path").to_string()),
            display_name: Some("whats-new".into()),
            rows: Some(24),
            cols: Some(80),
            authoring_kind: None,
            repository: None,
            size: None,
            whats_new_seed: Some(seed.clone()),
        };

        let on_remote_start =
            crate::start_agent_action(&state, &deck_wire_id(&remote_endpoint), request()).await;
        let asked =
            crate::start_agent_action(&state, &deck_wire_id(&local.endpoint), request()).await;
        let logged = configured_log_lines(&log, 1, asked.is_ok()).await;
        let on_local = local.registry.agent_records();
        let on_remote = named_records(&remote);
        let first_message = asked.as_ref().ok().and_then(|asked| {
            let pane = on_local
                .iter()
                .find(|record| record.id == asked.agent_id)?
                .pane_id_env
                .clone()?;
            local
                .registry
                .inbox()
                .rendered(&pane)
                .into_iter()
                .map(|delivery| delivery.text)
                .next()
        });
        let local_identity = local.endpoint.identity();
        local.shutdown();
        remote.shutdown();

        assert_eq!(
            on_remote_start.err().as_deref(),
            Some(crate::WHATS_NEW_LOCAL_ONLY),
            "a What's new start on another deck is refused"
        );
        let asked = asked.expect("this machine's daemon accepts the start");
        assert_eq!(asked.scope.identity(), local_identity);
        let record = on_local
            .iter()
            .find(|record| record.id == asked.agent_id)
            .unwrap_or_else(|| panic!("this machine's daemon lists agent {}", asked.agent_id));
        assert_eq!(record.cwd.as_deref(), home.to_str(), "the form's directory");
        assert_eq!(record.display_name.as_deref(), Some("whats-new"));
        assert_eq!(
            logged.lines().collect::<Vec<_>>(),
            [home.to_str().expect("a UTF-8 path")],
            "the form's command ran, in the form's directory"
        );
        let first_message = first_message.expect("the new pane has an inbox message");
        assert!(
            first_message.contains(&seed),
            "the pane's first inbox message is the list's seed:\n{first_message}\nwant:\n{seed}"
        );
        for text in [
            "Schedules run on any deck.",
            "The old filter syntax is removed.",
            "the search box's filter chips",
        ] {
            assert!(first_message.contains(text), "{text:?}:\n{first_message}");
        }
        assert!(
            on_remote.is_empty(),
            "the remote daemon gains nothing: {on_remote:?}"
        );
    }

    /// Scenario: two real daemons under **All Decks** — the local deck, which
    /// the selection resolves to, and a remote row routed to the second. A
    /// `schedule` authoring start aimed at the remote row's wire id lands on
    /// that deck: its registry lists the agent under the returned id, with the
    /// requested name, the directory the seed names, and a valid
    /// `DOT_AGENT_DECK_PANE_ID` of the desktop's minting — the pane the deck
    /// delivers the seed to. The local deck gains nothing, and the remote
    /// deck's options now carry the command as its last one.
    ///
    /// **What it fails against.** A start that read the selection would land
    /// on `local`, a real daemon here; one that sent no pane id would be
    /// refused by the deck, which requires one for an authoring start.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_authoring_start_aimed_at_another_deck_under_all_decks_lands_there_with_a_pane_id() {
        use dot_agent_deck::agent_pty::{DOT_AGENT_DECK_PANE_ID, is_valid_pane_id_env};
        use dot_agent_deck::authoring_seeds::AuthoringKind;
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("m7-land-local");
        let remote = RealDeck::start("m7-land-remote");
        let workdir = listing_tree(&remote.dir);
        let (settings, remote_endpoint) = all_decks_with_one_remote_row("build-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        state
            .tunnels
            .insert_route(
                &remote_endpoint,
                remote.endpoint.as_local().expect("local socket").path(),
            )
            .await;
        let remote_wire = deck_wire_id(&remote_endpoint);

        let started = crate::start_agent_action(
            &state,
            &remote_wire,
            authoring_start("m7-schedule", AuthoringKind::Schedule, &workdir),
        )
        .await;
        let options = crate::new_agent_options_on(&state, &remote_wire).await;

        let on_local = named_records(&local);
        let on_remote = remote.registry.agent_records();
        local.shutdown();
        remote.shutdown();

        let started = started.expect("the targeted deck accepts the authoring start");
        assert_eq!(started.scope.identity(), remote_endpoint.identity());
        let record = on_remote
            .iter()
            .find(|record| record.id == started.agent_id)
            .unwrap_or_else(|| panic!("the targeted deck lists agent {}", started.agent_id));
        assert_eq!(record.display_name.as_deref(), Some("m7-schedule"));
        assert_eq!(
            record.cwd.as_deref(),
            workdir.to_str(),
            "the directory the seed names"
        );
        let pane_id = record
            .pane_id_env
            .as_deref()
            .expect("an authoring agent carries the pane its seed is delivered to");
        assert!(
            is_valid_pane_id_env(pane_id) && pane_id.starts_with("desktop-"),
            "{DOT_AGENT_DECK_PANE_ID} is the one the desktop minted: {pane_id}"
        );
        assert!(
            on_local.is_empty(),
            "the local deck — the one All Decks resolves to — gains nothing: {on_local:?}"
        );
        match options.expect("the remote deck answers its options") {
            crate::dto::DesktopNewAgentOptions::Deck { last_command, .. } => {
                assert_eq!(
                    last_command.as_deref(),
                    Some("cat"),
                    "an authoring start records its command, as the TUI's does"
                );
            }
            other => panic!("the deck supports the query, got {other:?}"),
        }
    }

    /// Scenario: under **All Decks**, the remote row is a deck that lists
    /// directories and answers options but predates daemon-composed authoring
    /// seeds, and the local deck is a current real daemon. An authoring start
    /// aimed at the older deck is refused with the unsupported sentence and the
    /// deck receives nothing it did not advertise. An authoring start with no
    /// command, and one with no directory, are refused before any deck is
    /// asked; and one aimed at a deck the app is not observing is refused with
    /// `DeckScope::resolve`'s error. The local deck gains no agent throughout.
    ///
    /// **What it fails against.** A start that sent the field anyway — the
    /// older deck would count the request — or that fell back to the
    /// selection, which would put an agent on `local`.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_authoring_start_the_deck_cannot_serve_is_refused_and_sends_nothing() {
        use dot_agent_deck::authoring_seeds::AuthoringKind;
        use dot_agent_deck::daemon_protocol::CAP_AUTHORING_KIND;
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("m7-old-local");
        let older = OlderDeck::withholding("m7-old-remote", &[CAP_AUTHORING_KIND]);
        let workdir = listing_tree(&local.dir);
        let (settings, remote_endpoint) = all_decks_with_one_remote_row("old-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        state
            .tunnels
            .insert_route(&remote_endpoint, &older.socket)
            .await;
        let older_wire = deck_wire_id(&remote_endpoint);
        let local_wire = deck_wire_id(&local.endpoint);

        let on_older = crate::start_agent_action(
            &state,
            &older_wire,
            authoring_start("m7-older", AuthoringKind::Dispatcher, &workdir),
        )
        .await;
        let no_command = crate::start_agent_action(
            &state,
            &local_wire,
            crate::StartAgentRequest {
                command: None,
                ..authoring_start("m7-blank", AuthoringKind::Schedule, &workdir)
            },
        )
        .await;
        let no_cwd = crate::start_agent_action(
            &state,
            &local_wire,
            crate::StartAgentRequest {
                cwd: None,
                ..authoring_start("m7-nowhere", AuthoringKind::Schedule, &workdir)
            },
        )
        .await;
        let unobserved = crate::start_agent_action(
            &state,
            "deck-ffffffffffffffff",
            authoring_start("m7-unknown", AuthoringKind::Schedule, &workdir),
        )
        .await;
        let refused = older.refused.load(Ordering::SeqCst);
        let on_local = named_records(&local);

        local.shutdown();
        older.shutdown();

        let unsupported = match on_older {
            Ok(started) => panic!(
                "the older deck cannot compose a seed, yet {} started",
                started.agent_id
            ),
            Err(error) => error,
        };
        assert!(
            unsupported.contains("cannot start a `dispatcher` agent"),
            "the unsupported outcome, named for the kind: {unsupported}"
        );
        assert_eq!(
            refused, 0,
            "nothing but the handshakes reached a deck that does not advertise `{CAP_AUTHORING_KIND}`"
        );
        for (case, outcome, expected) in [
            ("no command", no_command, "default shell"),
            ("no directory", no_cwd, "directory"),
            (
                "an unobserved deck",
                unobserved,
                "that daemon is not one this app is observing",
            ),
        ] {
            match outcome {
                Ok(started) => panic!("{case}: must be refused, yet {} started", started.agent_id),
                Err(error) => assert!(error.contains(expected), "{case}: got {error}"),
            }
        }
        assert!(
            on_local.is_empty(),
            "nothing reached the local deck: {on_local:?}"
        );
    }

    /// Scenario (PRD #1223 audit D2): under **All Decks**, the remote row is a
    /// deck from before the listing verb — the deck on which the dialog sends
    /// the path the user typed — and the local deck is a current real daemon.
    /// A plain start naming a relative directory (`repo`, `./repo`, `../repo`,
    /// `~/repo`) is refused on either deck with the typed-path shape sentence,
    /// and neither deck receives it: the older one counts no request and the
    /// local one lists no agent. A plain start naming no directory is still
    /// started, on the local deck, in that deck's default directory.
    ///
    /// **What it fails against.** The start before D2, whose only `cwd` check
    /// was `is_valid_cwd`: `repo` passed it, so the older deck would count a
    /// `start-agent` it cannot decode, and the local deck would start `cat` in
    /// a directory relative to wherever its daemon was spawned from.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_relative_typed_directory_is_refused_before_any_deck_is_asked() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("d2-relative-local");
        let older = OlderDeck::start("d2-relative-remote");
        let (settings, remote_endpoint) = all_decks_with_one_remote_row("old-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        state
            .tunnels
            .insert_route(&remote_endpoint, &older.socket)
            .await;
        let older_wire = deck_wire_id(&remote_endpoint);
        let local_wire = deck_wire_id(&local.endpoint);

        let mut relative = Vec::new();
        for (deck, wire) in [("older", &older_wire), ("local", &local_wire)] {
            for typed in ["repo", "./repo", "../repo", "~/repo"] {
                let outcome = crate::start_agent_action(
                    &state,
                    wire,
                    crate::StartAgentRequest {
                        cwd: Some(typed.into()),
                        ..plain_start("d2-relative")
                    },
                )
                .await;
                relative.push((deck, typed, outcome));
            }
        }
        let default_directory =
            crate::start_agent_action(&state, &local_wire, plain_start("d2-default")).await;
        let refused = older.refused.load(Ordering::SeqCst);
        let on_local = named_records(&local);

        local.shutdown();
        older.shutdown();

        for (deck, typed, outcome) in relative {
            match outcome {
                Ok(started) => panic!(
                    "{deck} deck: `{typed}` is relative, yet agent {} started",
                    started.agent_id
                ),
                Err(error) => assert!(
                    error.contains("enter an absolute directory path"),
                    "{deck} deck, `{typed}`: refused with the typed-path shape sentence, got {error}"
                ),
            }
        }
        assert_eq!(
            refused, 0,
            "the older deck was sent no request beyond a handshake"
        );
        let started = default_directory.expect("a start naming no directory is still allowed");
        assert_eq!(
            on_local,
            vec![(started.agent_id, Some("d2-default".to_string()))],
            "the local deck started only the default-directory agent"
        );
    }

    // -----------------------------------------------------------------------
    // PRD #1223 M6 — orchestrations from the New agent dialog
    // -----------------------------------------------------------------------

    /// PRD #1885: approve every orchestration of the config in `project`,
    /// through the real store API, in a store private to this test process —
    /// the daemon these tests run in-process prepares only an approved
    /// orchestration, and they are about the launch, not the approval.
    #[cfg(unix)]
    fn approve_project(project: &std::path::Path) {
        use dot_agent_deck::project_trust::{TrustStore, approve_all};
        use_test_trust_store();
        approve_all(&TrustStore::default_location(), project).expect("approve the fixture config");
    }

    /// Point this test process's approval store at a private directory, once,
    /// so no test reads or writes the user's own approvals.
    #[cfg(unix)]
    fn use_test_trust_store() {
        use dot_agent_deck::project_trust::TrustStore;
        static STORE: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        let store = STORE.get_or_init(|| tempfile::tempdir().expect("mint the trust store dir"));
        let _ = TrustStore::use_state_dir_for_this_process(store.path().to_path_buf());
    }

    /// Scenario (PRD #1885): a real deck and a project whose orchestration
    /// `m6` nobody approved. The review query answers it `never_approved` with
    /// every role's command and prompt (a control character in the prompt
    /// shown escaped, line by line), and launching it is refused with
    /// `not-approved` and starts nothing. An approval carrying a digest of
    /// other text is refused with `trust-text-changed` and records nothing;
    /// one carrying the shown digest records it, the query then answers
    /// `approved`, and the same launch starts both roles.
    ///
    /// **What it fails against.** A bridge that approved without the digest,
    /// or a daemon that started an unapproved orchestration.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_unapproved_orchestration_is_reviewed_approved_with_the_shown_digest_then_started() {
        use crate::trust_review::{
            DesktopProjectTrust, approve_project_trust_on, project_trust_state_on,
        };
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        use_test_trust_store();
        let local = RealDeck::start("trust-review");
        let project = local.dir.join("trust-project");
        std::fs::create_dir_all(&project).expect("create the project");
        std::fs::write(
            project.join(".dot-agent-deck.toml"),
            "[[orchestrations]]\nname = \"m6\"\n\n[[orchestrations.roles]]\nname = \"planner\"\ncommand = \"sh -c 'echo planner-configured >> configured.log; sleep 600'\"\nstart = true\nprompt_template = \"plan it\\u001b[2J\\nsecond line\"\n\n[[orchestrations.roles]]\nname = \"builder\"\ncommand = \"sh -c 'echo builder-configured >> configured.log; sleep 600'\"\ndescription = \"builds\"\n",
        )
        .expect("write the project config");
        let project = std::fs::canonicalize(&project).expect("canonicalize the project");
        let project_wire = project.to_str().expect("a UTF-8 path").to_string();
        let (settings, _unused_remote) = all_decks_with_one_remote_row("trust-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        let local_wire = deck_wire_id(&local.endpoint);

        let first = project_trust_state_on(&state, Some(&local_wire), &project_wire, "m6").await;
        let Ok(DesktopProjectTrust::Review(shown)) = first else {
            panic!("the deck answers a review: {first:?}");
        };
        assert_eq!(shown.state, "never_approved");
        assert_eq!(shown.orchestration, "m6");
        let names: Vec<_> = shown.roles.iter().map(|role| role.name.as_str()).collect();
        assert_eq!(names, ["planner", "builder"]);
        assert!(shown.roles[0].command.contains("planner-configured"));
        assert_eq!(
            shown.roles[0].prompt.as_deref(),
            Some(&["plan it\\u{1b}[2J".to_string(), "second line".to_string()][..]),
            "the prompt arrives escaped, one string per line"
        );
        assert_eq!(
            shown.roles[1].description.as_deref(),
            Some(&["builds".to_string()][..])
        );

        let refused = crate::start_orchestration_action(
            &state,
            &local_wire,
            orchestration_start(&project_wire, Some("trust-review-1"), None),
        )
        .await;
        let refusal = refused
            .err()
            .map(|error| format!("{error:?}"))
            .unwrap_or_default();
        assert!(
            refusal.contains("not-approved"),
            "an unapproved launch is refused: {refusal}"
        );
        assert!(
            named_records(&local).is_empty(),
            "nothing started while unapproved"
        );

        let stale = approve_project_trust_on(
            &state,
            Some(&local_wire),
            &project_wire,
            "m6",
            &"0".repeat(64),
        )
        .await;
        assert!(
            stale
                .as_ref()
                .is_err_and(|error| error.contains("trust-text-changed")),
            "a digest of other text approves nothing: {stale:?}"
        );

        let approved = approve_project_trust_on(
            &state,
            Some(&local_wire),
            &project_wire,
            "m6",
            &shown.digest,
        )
        .await;
        assert!(
            matches!(&approved, Ok(DesktopProjectTrust::Review(view)) if view.state == "approved"),
            "the shown digest approves it: {approved:?}"
        );
        let again = project_trust_state_on(&state, Some(&local_wire), &project_wire, "m6").await;
        assert!(
            matches!(&again, Ok(DesktopProjectTrust::Review(view)) if view.state == "approved"),
            "{again:?}"
        );

        let started = crate::start_orchestration_action(
            &state,
            &local_wire,
            orchestration_start(&project_wire, Some("trust-review-2"), None),
        )
        .await;
        assert!(
            started.is_ok(),
            "the approved orchestration starts: {:?}",
            started.err()
        );
    }

    /// The lines `configured.log` holds once `expected` roles have written
    /// theirs, waiting only when `launched` says the roles were started.
    ///
    /// The poll returns as soon as the lines are there, so its bound costs a
    /// green run nothing; it is generous because the lines come from `sh`
    /// children the deck forks on a PTY, and on a loaded box (load averages
    /// near 7 measured on 2026-12-09, issue #929) the old 5 s bound expired
    /// before either had run, which failed the assertion on an empty log. A
    /// launch that failed waits for nothing, so its own error is what fails.
    #[cfg(unix)]
    async fn configured_log_lines(
        log: &std::path::Path,
        expected: usize,
        launched: bool,
    ) -> String {
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            let lines = std::fs::read_to_string(log).unwrap_or_default();
            if !launched
                || lines.lines().count() >= expected
                || std::time::Instant::now() >= deadline
            {
                return lines;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// A project under `root` whose one orchestration, `m6`, has a Pi start
    /// role and an OpenCode worker — both DECLARED on `sh` stand-ins, so the
    /// deck's use of the declaration is observable — and whose commands each
    /// append a distinct line to `configured.log` in the project and then stay
    /// alive. Returns the canonical project path.
    #[cfg(unix)]
    fn configured_orchestration_project(root: &std::path::Path) -> std::path::PathBuf {
        let project = root.join("m6-project");
        std::fs::create_dir_all(&project).expect("create the project");
        std::fs::write(
            project.join(".dot-agent-deck.toml"),
            r#"
[[orchestrations]]
name = "m6"

[[orchestrations.roles]]
name = "planner"
command = "sh -c 'echo planner-configured >> configured.log; sleep 600'"
agent = "pi"
start = true

[[orchestrations.roles]]
name = "builder"
command = "sh -c 'echo builder-configured >> configured.log; sleep 600'"
agent = "opencode"
"#,
        )
        .expect("write the project config");
        let project = std::fs::canonicalize(&project).expect("canonicalize the project");
        approve_project(&project);
        project
    }

    /// PRD #1223 audit V4: the same project with the orchestration name
    /// declared TWICE, each declaration role-bearing and each with its own
    /// commands. Config validation only warns about this, and
    /// `PrepareOrchestration` takes the first declaration.
    #[cfg(unix)]
    fn namesake_orchestration_project(root: &std::path::Path) -> std::path::PathBuf {
        let project = root.join("v4-project");
        std::fs::create_dir_all(&project).expect("create the project");
        std::fs::write(
            project.join(".dot-agent-deck.toml"),
            r#"
[[orchestrations]]
name = "m6"

[[orchestrations.roles]]
name = "planner"
command = "sh -c 'echo first-planner >> configured.log; sleep 600'"
start = true

[[orchestrations]]
name = "m6"

[[orchestrations.roles]]
name = "planner"
command = "sh -c 'echo second-planner >> configured.log; sleep 600'"
start = true

[[orchestrations]]
name = "solo"

[[orchestrations.roles]]
name = "planner"
command = "sh -c 'echo solo-planner >> configured.log; sleep 600'"
start = true
"#,
        )
        .expect("write the project config");
        let project = std::fs::canonicalize(&project).expect("canonicalize the project");
        approve_project(&project);
        project
    }

    #[cfg(unix)]
    fn orchestration_start(
        path: &str,
        title: Option<&str>,
        config_revision: Option<String>,
    ) -> crate::StartOrchestrationRequest {
        crate::StartOrchestrationRequest {
            path: path.to_string(),
            orchestration: "m6".into(),
            display_title: title.map(str::to_string),
            config_revision,
            rows: Some(24),
            cols: Some(80),
        }
    }

    /// Scenario: two real daemons under **All Decks** — the local deck, which
    /// the selection resolves to, and a remote row routed to the second, whose
    /// filesystem holds a project with a two-role orchestration. The dialog's
    /// orchestrations query aimed at the remote row answers that project's
    /// orchestration (and an ordinary directory beside it is "not a project",
    /// not an error); launching it there with a run title starts both roles ON
    /// THAT DECK with the commands its config gives them — observed as the
    /// lines they write — under the title, one shared orchestration id and
    /// the declared agent types, and names the planner as the start role. The
    /// Pi start role holds the preparation's coordinator prompt as its native
    /// seed, which is how the TUI delivers to one. The local deck gains nothing.
    ///
    /// **What it fails against.** A launch that read the selection would land
    /// on `local`; one that sent no `use_configured_command` would start the
    /// deck's default shell, so neither line would appear; one that delivered
    /// the prompt itself as well would leave nothing for the Pi pane to pull.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_orchestration_aimed_at_another_deck_under_all_decks_lands_there_with_its_configured_commands()
     {
        use dot_agent_deck::agent_pty::TabMembership;
        use dot_agent_deck::event::AgentType;
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("m6-land-local");
        let remote = RealDeck::start("m6-land-remote");
        let project = configured_orchestration_project(&remote.dir);
        let ordinary = listing_tree(&remote.dir).join("alpha");
        let (settings, remote_endpoint) = all_decks_with_one_remote_row("build-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        state
            .tunnels
            .insert_route(
                &remote_endpoint,
                remote.endpoint.as_local().expect("local socket").path(),
            )
            .await;
        let remote_wire = deck_wire_id(&remote_endpoint);
        let project_wire = project.to_str().expect("a UTF-8 path").to_string();

        let offered = crate::new_agent_orchestrations_on(&state, &remote_wire, &project_wire).await;
        let not_project = crate::new_agent_orchestrations_on(
            &state,
            &remote_wire,
            ordinary.to_str().expect("a UTF-8 path"),
        )
        .await;
        let revision = match &offered {
            Ok(crate::dto::DesktopNewAgentOrchestrations::Project(project)) => {
                project.config_revision.clone()
            }
            _ => None,
        };
        let started = crate::start_orchestration_action(
            &state,
            &remote_wire,
            orchestration_start(&project_wire, Some("m6-project-orchestrator-1"), revision),
        )
        .await;
        let lines = configured_log_lines(&project.join("configured.log"), 2, started.is_ok()).await;
        let on_local = named_records(&local);
        let on_remote = remote.registry.agent_records();
        let planner_seed = started.as_ref().ok().and_then(|started| {
            let pane = on_remote
                .iter()
                .find(|record| record.id == started.start_agent_id)?
                .pane_id_env
                .clone()?;
            // PRD #1666 S5: the deck's seed is the pane's first inbox message.
            remote
                .registry
                .inbox()
                .rendered(&pane)
                .into_iter()
                .map(|delivery| delivery.text)
                .next()
        });
        local.shutdown();
        remote.shutdown();

        match offered.expect("the remote deck answers the orchestrations query") {
            crate::dto::DesktopNewAgentOrchestrations::Project(resolved) => {
                assert_eq!(resolved.path, project_wire);
                let names: Vec<&str> = resolved
                    .orchestrations
                    .iter()
                    .map(|orchestration| orchestration.name.as_str())
                    .collect();
                assert_eq!(names, ["m6"]);
            }
            other => panic!("the project resolves on its deck, got {other:?}"),
        }
        assert!(
            matches!(
                not_project,
                Ok(crate::dto::DesktopNewAgentOrchestrations::NotProject)
            ),
            "an ordinary directory is an answer, not an error: {not_project:?}"
        );
        let started = started.expect("the targeted deck launches the orchestration");
        assert_eq!(started.scope.identity(), remote_endpoint.identity());
        assert_eq!(started.agent_ids.len(), 2);
        assert!(
            lines.lines().any(|line| line == "planner-configured")
                && lines.lines().any(|line| line == "builder-configured"),
            "both roles ran the commands their config gives them: {lines:?}"
        );
        let mut orchestration_ids = std::collections::HashSet::new();
        for (role, agent_type, is_start) in [
            ("planner", AgentType::Pi, true),
            ("builder", AgentType::OpenCode, false),
        ] {
            let record = on_remote
                .iter()
                .find(|record| record.display_name.as_deref() == Some(role))
                .unwrap_or_else(|| panic!("the targeted deck lists {role}: {on_remote:?}"));
            assert!(started.agent_ids.contains(&record.id));
            assert_eq!(
                record.agent_type,
                Some(agent_type),
                "{role}: declared agent"
            );
            assert_eq!(record.id == started.start_agent_id, is_start, "{role}");
            match record.tab_membership.as_ref() {
                Some(TabMembership::Orchestration {
                    name,
                    role_name,
                    is_start_role,
                    display_title,
                    orchestration_id,
                    ..
                }) => {
                    assert_eq!(name, "m6");
                    assert_eq!(role_name, role);
                    assert_eq!(*is_start_role, is_start);
                    assert_eq!(display_title.as_deref(), Some("m6-project-orchestrator-1"));
                    orchestration_ids.insert(orchestration_id.clone());
                }
                other => panic!("{role}: an orchestration membership, got {other:?}"),
            }
        }
        assert_eq!(
            orchestration_ids.len(),
            1,
            "one orchestration id for the run"
        );
        assert!(
            planner_seed
                .as_deref()
                .is_some_and(|seed| seed.contains("orchestrator-context")),
            "the Pi start role holds the deck-composed coordinator prompt: {planner_seed:?}"
        );
        assert!(
            on_local.is_empty(),
            "the local deck — the one All Decks resolves to — gains nothing: {on_local:?}"
        );
    }

    /// Scenario (PRD #1223 audit V4): a real deck whose project declares the
    /// orchestration name `m6` twice, each declaration with roles and its own
    /// command. A launch naming it is refused at the action boundary with the
    /// dialog's reason, the deck starts nothing, and — the half the dialog's
    /// disabled chips cannot give — NO preparation runs, so no coordinator
    /// context is published over whatever else the project holds. The uniquely
    /// named `solo` in the same project still launches, so the check refuses
    /// the ambiguity and not the project.
    ///
    /// **What it fails against.** Without the check the launch reaches
    /// `PrepareOrchestration`, which takes the FIRST declaration: the context file
    /// appears and `first-planner` runs under a name the user could equally
    /// have meant for the second.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_namesake_orchestration_is_refused_before_anything_is_prepared() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("v4-namesake");
        let project = namesake_orchestration_project(&local.dir);
        let project_wire = project.to_str().expect("a UTF-8 path").to_string();
        let (settings, _unused_remote) = all_decks_with_one_remote_row("v4-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        let local_wire = deck_wire_id(&local.endpoint);

        let offered = crate::new_agent_orchestrations_on(&state, &local_wire, &project_wire).await;
        let refused = crate::start_orchestration_action(
            &state,
            &local_wire,
            orchestration_start(&project_wire, Some("v4-project-orchestrator-1"), None),
        )
        .await;
        let after_refusal = named_records(&local);
        // Issue #1233: a publish writes its own `orchestrator-context-<id>.md`
        // and refreshes the fixed-name mirror, so any entry matching the prefix
        // is a publish.
        let context_dir = project.join(".dot-agent-deck");
        let published = || {
            std::fs::read_dir(&context_dir).is_ok_and(|entries| {
                entries.filter_map(Result::ok).any(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("orchestrator-context")
                })
            })
        };
        let published_after_refusal = published();
        let solo = crate::start_orchestration_action(
            &state,
            &local_wire,
            crate::StartOrchestrationRequest {
                path: project_wire.clone(),
                orchestration: "solo".into(),
                display_title: Some("v4-project-orchestrator-2".into()),
                config_revision: None,
                rows: Some(24),
                cols: Some(80),
            },
        )
        .await;
        // Read before the shutdown, which takes the deck's scratch tree — and
        // the project inside it — with it.
        let published_after_solo = published();
        local.shutdown();

        match offered.expect("the deck answers the orchestrations query") {
            crate::dto::DesktopNewAgentOrchestrations::Project(resolved) => {
                let names: Vec<&str> = resolved
                    .orchestrations
                    .iter()
                    .map(|orchestration| orchestration.name.as_str())
                    .collect();
                assert_eq!(
                    names,
                    ["m6", "m6", "solo"],
                    "the deck lists both declarations; the desktop is what refuses the ambiguity"
                );
            }
            other => panic!("the project resolves on its deck, got {other:?}"),
        }
        match refused {
            Ok(started) => panic!(
                "a namesake orchestration must not launch, yet {} started",
                started.start_agent_id
            ),
            Err(error) => assert_eq!(
                error.message(),
                "This project defines more than one orchestration named m6; rename one to launch \
                 it here. Nothing was started."
            ),
        }
        assert!(
            after_refusal.is_empty(),
            "the refused launch started nothing: {after_refusal:?}"
        );
        assert!(
            !published_after_refusal,
            "the refused launch did not reach PrepareOrchestration, so it published no orchestrator context"
        );
        let solo =
            solo.expect("the uniquely named orchestration in the same project still launches");
        assert_eq!(solo.agent_ids.len(), 1);
        assert!(
            published_after_solo,
            "the launch that WAS prepared published its orchestrator context"
        );
    }

    /// Scenario: under **All Decks**, one remote row is a deck that offers the
    /// project verbs but predates `prepared-role-command`, and a second offers
    /// no prepare verb at all; the local deck is a current real daemon.
    /// The orchestrations query answers each older deck `unsupported` with its
    /// reason — the missing configured-command start, and the connection's own
    /// `projectActionsReason` — and a launch aimed at the first is refused with
    /// the same sentence. Neither deck receives a single request beyond the
    /// handshake: no `ResolveProject`, and no `PrepareOrchestration` publishing a
    /// context nothing could read. A query and a launch aimed at a deck the
    /// app is not observing are refused with `DeckScope::resolve`'s error, and
    /// the local deck gains nothing throughout.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_orchestration_the_deck_cannot_start_is_withheld_and_sends_nothing() {
        use dot_agent_deck::daemon_protocol::{
            CAP_PREPARE_ORCHESTRATION, CAP_PREPARE_WORKFLOW, CAP_PREPARED_ROLE_COMMAND,
            CAP_START_PREPARED_AGENT,
        };
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("m6-old-local");
        let older = OlderDeck::withholding("m6-old-remote", &[CAP_PREPARED_ROLE_COMMAND]);
        let oldest = OlderDeck::withholding(
            "m6-oldest-remote",
            &[
                CAP_PREPARE_ORCHESTRATION,
                CAP_PREPARE_WORKFLOW,
                CAP_START_PREPARED_AGENT,
                CAP_PREPARED_ROLE_COMMAND,
            ],
        );
        let project = configured_orchestration_project(&local.dir);
        let project_wire = project.to_str().expect("a UTF-8 path").to_string();
        let (mut settings, older_endpoint) = all_decks_with_one_remote_row("old-box.example.com");
        let oldest_endpoint = add_remote_row(&mut settings, "oldest-box.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        state
            .tunnels
            .insert_route(&older_endpoint, &older.socket)
            .await;
        state
            .tunnels
            .insert_route(&oldest_endpoint, &oldest.socket)
            .await;
        let older_wire = deck_wire_id(&older_endpoint);
        let oldest_wire = deck_wire_id(&oldest_endpoint);

        let older_query =
            crate::new_agent_orchestrations_on(&state, &older_wire, &project_wire).await;
        let oldest_query =
            crate::new_agent_orchestrations_on(&state, &oldest_wire, &project_wire).await;
        let older_launch = crate::start_orchestration_action(
            &state,
            &older_wire,
            orchestration_start(&project_wire, Some("run"), None),
        )
        .await;
        let unobserved_query =
            crate::new_agent_orchestrations_on(&state, "deck-ffffffffffffffff", &project_wire)
                .await;
        let unobserved_launch = crate::start_orchestration_action(
            &state,
            "deck-ffffffffffffffff",
            orchestration_start(&project_wire, Some("run"), None),
        )
        .await;
        let refused = older.refused.load(Ordering::SeqCst) + oldest.refused.load(Ordering::SeqCst);
        let on_local = named_records(&local);
        local.shutdown();
        older.shutdown();
        oldest.shutdown();

        match older_query.expect("an older deck answers, it does not fail") {
            crate::dto::DesktopNewAgentOrchestrations::Unsupported { reason } => {
                assert_eq!(reason, crate::CONFIGURED_ROLE_COMMAND_UNSUPPORTED);
            }
            other => panic!("the deck cannot start configured roles, got {other:?}"),
        }
        match oldest_query.expect("an older deck answers, it does not fail") {
            crate::dto::DesktopNewAgentOrchestrations::Unsupported { reason } => {
                assert!(
                    reason.contains("cannot offer projects or activate orchestrations")
                        && !reason.contains(CAP_PREPARE_ORCHESTRATION),
                    "the connection's projectActionsReason: {reason}"
                );
            }
            other => panic!("the deck has no project verbs, got {other:?}"),
        }
        match older_launch {
            Ok(started) => panic!(
                "the older deck cannot start configured roles, yet {} started",
                started.start_agent_id
            ),
            Err(error) => assert_eq!(error.message(), crate::CONFIGURED_ROLE_COMMAND_UNSUPPORTED),
        }
        assert_eq!(
            refused, 0,
            "nothing but handshakes reached a deck that cannot launch from this flow"
        );
        for (case, error) in [
            ("query", unobserved_query.err()),
            (
                "launch",
                unobserved_launch
                    .err()
                    .map(|error| error.message().to_string()),
            ),
        ] {
            assert!(
                error.as_deref().is_some_and(
                    |error| error.contains("that daemon is not one this app is observing")
                ),
                "{case}: an unobserved deck is refused with the resolve error: {error:?}"
            );
        }
        assert!(
            on_local.is_empty(),
            "nothing reached the local deck: {on_local:?}"
        );
    }

    /// Scenario: A real daemon lists an orchestrator and two open worker instances sharing a declared role index. Stop worker-1 through the desktop action and refresh: only its row disappears, and it never appears among unexpectedly ended roles; a third instance that exits on its own does appear there.
    #[cfg(unix)]
    #[tokio::test]
    async fn stopping_an_instance_does_not_list_it_as_an_unexpectedly_ended_role() {
        use dot_agent_deck::agent_pty::{DOT_AGENT_DECK_PANE_ID, SpawnOptions, TabMembership};
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("929-stop-instance");
        let (settings, _) = all_decks_with_one_remote_row("unused-929.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        let spawn = |name: &str, role_index: usize, command: &str| {
            local
                .registry
                .spawn_agent(SpawnOptions {
                    command: Some(command),
                    cwd: Some(local.dir.to_str().unwrap()),
                    env: vec![(DOT_AGENT_DECK_PANE_ID.into(), name.into())],
                    display_name: Some(name),
                    tab_membership: Some(TabMembership::Orchestration {
                        name: "on-demand".into(),
                        role_index,
                        role_name: name.into(),
                        is_start_role: role_index == 0,
                        orchestration_cwd: Some(local.dir.to_string_lossy().into_owned()),
                        display_title: None,
                        orchestration_id: Some("929-stop-instance".into()),
                    }),
                    ..Default::default()
                })
                .expect("spawn an instance in the real registry")
        };
        let orchestrator = spawn("orchestrator", 0, "cat");
        let first = spawn("worker-1", 1, "cat");
        let second = spawn("worker-2", 1, "cat");
        let before = snapshot_of(&local.endpoint, &state.daemon).await;
        assert_eq!(before.agents.len(), 3);
        assert!(before.ended_roles.is_empty());
        let wire = deck_wire_id(&local.endpoint);
        crate::stop_agent_action(&state, &wire, &first, &local.incarnation(), false)
            .await
            .expect("desktop stop succeeds for the selected instance");
        let after = snapshot_of(&local.endpoint, &state.daemon).await;
        assert_eq!(after.connection.status, ConnectionStatus::Connected);
        let ids: Vec<_> = after.agents.iter().map(|agent| agent.id.as_str()).collect();
        assert!(!ids.contains(&first.as_str()), "the stopped row is gone");
        assert!(ids.contains(&orchestrator.as_str()) && ids.contains(&second.as_str()));
        assert!(
            after.ended_roles.is_empty(),
            "a user stop must not be reported as unexpected: {:?}",
            after.ended_roles
        );

        // Control: the bridge must still surface a genuine unexpected exit.
        let failed = spawn("worker-3", 1, "sh -c 'exit 1'");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let ended = loop {
            let snapshot = snapshot_of(&local.endpoint, &state.daemon).await;
            if !snapshot.ended_roles.is_empty() || tokio::time::Instant::now() >= deadline {
                break snapshot.ended_roles;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        local.shutdown();
        assert_eq!(
            ended.len(),
            1,
            "only the natural exit is unexpected: {ended:?}"
        );
        assert_eq!(ended[0].agent_id, failed);
        assert_eq!(ended[0].role_name, "worker-3");
    }

    /// Scenario (issue #929): a real daemon runs an on-demand orchestration whose config declares `worker` and a role named `reviewer-1`. Its orchestrator, the declared `reviewer-1` and the instance `worker-1` are started; the desktop's snapshot marks `worker-1` alone as an instance, so the close dialog can tell it from a declared role with a similar name.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_snapshot_marks_an_on_demand_instance_and_not_a_declared_role_named_like_one() {
        use dot_agent_deck::agent_pty::{DOT_AGENT_DECK_PANE_ID, TabMembership};
        use dot_agent_deck::daemon_client::StartAgentOptions;
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("929-instance-mark");
        let (settings, _) = all_decks_with_one_remote_row("unused-929.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        std::fs::write(
            local.dir.join(".dot-agent-deck.toml"),
            "[[orchestrations]]\nname = \"od\"\non_demand = true\n\n\
             [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
             [[orchestrations.roles]]\nname = \"worker\"\ncommand = \"cat\"\n\n\
             [[orchestrations.roles]]\nname = \"reviewer-1\"\ncommand = \"cat\"\n",
        )
        .expect("write the project config");
        let cwd = local.dir.to_string_lossy().into_owned();
        let state = crate::terminal::DesktopState::default();
        let client = DaemonClient::for_endpoint(&local.endpoint).expect("a local client");
        for (role_name, role_index) in [("orchestrator", 0), ("worker-1", 1), ("reviewer-1", 2)] {
            client
                .start_agent(StartAgentOptions {
                    command: Some("cat".into()),
                    cwd: Some(cwd.clone()),
                    display_name: Some(role_name.into()),
                    rows: 24,
                    cols: 80,
                    env: vec![(DOT_AGENT_DECK_PANE_ID.into(), format!("pane-{role_name}"))],
                    tab_membership: Some(TabMembership::Orchestration {
                        name: "od".into(),
                        role_index,
                        role_name: role_name.into(),
                        is_start_role: role_index == 0,
                        orchestration_cwd: Some(cwd.clone()),
                        display_title: None,
                        orchestration_id: Some("929-instance-mark".into()),
                    }),
                    ..Default::default()
                })
                .await
                .expect("start a role over the real protocol");
        }
        let snapshot = snapshot_of(&local.endpoint, &state.daemon).await;
        local.shutdown();
        let mut marks: Vec<_> = snapshot
            .agents
            .iter()
            .map(|agent| match &agent.tab {
                DesktopTab::Orchestration {
                    role_name,
                    on_demand_instance,
                    ..
                } => (role_name.as_str(), *on_demand_instance),
                other => panic!("not an orchestration row: {other:?}"),
            })
            .collect();
        marks.sort();
        assert_eq!(
            marks,
            [
                ("orchestrator", false),
                ("reviewer-1", false),
                ("worker-1", true)
            ]
        );
        let worker = snapshot
            .agents
            .iter()
            .find(|agent| agent.display_name.as_deref() == Some("worker-1"))
            .expect("the instance's row");
        assert_eq!(
            serde_json::to_value(&worker.tab).unwrap()["onDemandInstance"],
            true,
            "the key the webview reads"
        );
    }

    /// The project [`configured_orchestration_project`] writes, with
    /// `on_demand = <on_demand>` set on its orchestration (issue #929).
    #[cfg(unix)]
    fn on_demand_orchestration_project(
        root: &std::path::Path,
        on_demand: bool,
    ) -> std::path::PathBuf {
        let project = configured_orchestration_project(root);
        let config = project.join(".dot-agent-deck.toml");
        let text = std::fs::read_to_string(&config).expect("read the project config");
        let text = text.replacen(
            "name = \"m6\"\n",
            &format!("name = \"m6\"\non_demand = {on_demand}\n"),
            1,
        );
        assert!(text.contains("on_demand = "), "the flag was written");
        std::fs::write(&config, text).expect("write the project config");
        approve_project(&project);
        project
    }

    /// Scenario (issue #929): under **All Decks**, a remote row's deck is a
    /// release from before on-demand orchestrations: it advertises everything
    /// but `on-demand-orchestration`, and its project sets `on_demand = true`.
    /// The New agent form shows the replace-the-daemon reason instead of the
    /// chips, and the New agent launch is refused with it. The deck receives
    /// nothing beyond the handshake, so nothing is prepared and no role
    /// starts; the local deck gains nothing.
    ///
    /// **What it fails against.** A launch that prepared first and checked the
    /// prepared flag afterwards: an older deck ignores the `on_demand` key, so
    /// its preparation says `false` and every role would start at once.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_orchestration_on_a_deck_without_on_demand_support_is_refused_before_anything_is_prepared()
     {
        use dot_agent_deck::daemon_protocol::CAP_ON_DEMAND_ORCHESTRATION;
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("929-old-local");
        let older = OlderDeck::withholding("929-old-remote", &[CAP_ON_DEMAND_ORCHESTRATION]);
        let project = on_demand_orchestration_project(&local.dir, true);
        let project_wire = project.to_str().expect("a UTF-8 path").to_string();
        let (settings, older_endpoint) = all_decks_with_one_remote_row("old-929.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        state
            .tunnels
            .insert_route(&older_endpoint, &older.socket)
            .await;
        let older_wire = deck_wire_id(&older_endpoint);

        let query = crate::new_agent_orchestrations_on(&state, &older_wire, &project_wire).await;
        let launched = crate::start_orchestration_action(
            &state,
            &older_wire,
            orchestration_start(&project_wire, Some("run"), None),
        )
        .await;
        let refused = older.refused.load(Ordering::SeqCst);
        let on_local = named_records(&local);
        let ran = project.join("configured.log").exists();
        local.shutdown();
        older.shutdown();

        match query.expect("an older deck answers, it does not fail") {
            crate::dto::DesktopNewAgentOrchestrations::Unsupported { reason } => {
                assert_eq!(reason, crate::ON_DEMAND_ORCHESTRATION_UNSUPPORTED);
            }
            other => panic!("the deck cannot open on-demand orchestrations, got {other:?}"),
        }
        match launched {
            Ok(started) => panic!(
                "the older deck cannot open on-demand orchestrations, yet {} started",
                started.start_agent_id
            ),
            Err(error) => assert_eq!(error.message(), crate::ON_DEMAND_ORCHESTRATION_UNSUPPORTED),
        }
        assert_eq!(
            refused, 0,
            "nothing but handshakes reached the older deck: no preparation was sent"
        );
        assert!(
            on_local.is_empty(),
            "nothing reached the local deck: {on_local:?}"
        );
        assert!(!ran, "no role ran");
    }

    /// Scenario (issue #929): the New agent form launches an orchestration that
    /// sets `on_demand = false` explicitly, on a current real daemon that
    /// advertises `on-demand-orchestration`. Both roles start with their
    /// configured commands, as an orchestration without the key does: the
    /// capability check refuses an older deck, not an ordinary orchestration.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_orchestration_with_on_demand_false_opens_every_role_on_a_current_deck() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("929-off-local");
        let (settings, _remote) = all_decks_with_one_remote_row("build-929.example.com");
        let _local_deck = apply_all_decks_over(&local, &settings);
        let mut only_local = settings.clone();
        only_local
            .endpoints
            .as_mut()
            .expect("built with an [endpoints] section")
            .selection = crate::settings::Selection::Local;
        crate::dto::apply_settings_selection(&only_local);
        let project = on_demand_orchestration_project(&local.dir, false);
        let state = crate::terminal::DesktopState::default();

        let started = crate::start_orchestration_action(
            &state,
            &deck_wire_id(&local.endpoint),
            orchestration_start(
                project.to_str().expect("a UTF-8 path"),
                Some("929-off-1"),
                None,
            ),
        )
        .await;
        let lines = configured_log_lines(&project.join("configured.log"), 2, started.is_ok()).await;
        local.shutdown();

        let started = match started {
            Ok(started) => started,
            Err(error) => panic!("the launch starts: {}", error.message()),
        };
        assert_eq!(started.agent_ids.len(), 2, "both roles started");
        let mut lines: Vec<&str> = lines.lines().collect();
        lines.sort_unstable();
        assert_eq!(
            lines,
            ["builder-configured", "planner-configured"],
            "each role ran its configured command"
        );
    }

    /// Scenario (issue #824 review): a project's commands hold a tab, a
    /// literal backslash followed by `t`, quotes, and a line break, and one
    /// role's name holds a space, quotes, an accent and a text-direction
    /// character. The review shows every command and name escaped, quotes as
    /// written.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_review_shows_the_commands_and_names_escaped() {
        use crate::trust_review::{DesktopProjectTrust, project_trust_state_on};
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local = RealDeck::start("824-raw-local");
        let project = local.dir.join("raw-project");
        std::fs::create_dir_all(&project).expect("create the project");
        let config = project.join(".dot-agent-deck.toml");
        // A real tab inside the planner's TOML string, a literal backslash-t
        // inside the builder's literal string, and a text-direction character
        // in a role's name, written as escapes here so the source holds none.
        let original = concat!(
            "\n[[orchestrations]]\nname = \"raw\"\n\n",
            "[[orchestrations.roles]]\nname = \"planner\"\ncommand = \"claude\t--model sonnet\"\nstart = true\n\n",
            "[[orchestrations.roles]]\nname = \"builder\"\ncommand = 'echo a\\tb \"quoted\"'\n\n",
            "[[orchestrations.roles]]\nname = \"notes\"\ncommand = \"\"\"\nfirst line\nsecond line\"\"\"\n\n",
            "[[orchestrations.roles]]\nname = \"r\u{f4}le \\\"x\\\" \u{202e}y\"\ncommand = \"cat\"\n",
        );
        std::fs::write(&config, original).expect("write the project config");
        let project = std::fs::canonicalize(&project).expect("canonicalize the project");
        approve_project(&project);
        let settings = crate::settings::DesktopSettings::default();
        let _local_deck = apply_all_decks_over(&local, &settings);
        let state = crate::terminal::DesktopState::default();
        let wire = deck_wire_id(&local.endpoint);
        let path = project.to_str().expect("a UTF-8 path").to_string();

        let review = project_trust_state_on(&state, Some(&wire), &path, "raw").await;
        let view = match review {
            Ok(DesktopProjectTrust::Review(view)) => view,
            other => panic!("the deck answers the review: {other:?}"),
        };
        let role = |name: &str| {
            view.roles
                .iter()
                .find(|role| role.name == name)
                .unwrap_or_else(|| panic!("role {name:?} is in the review"))
                .clone()
        };
        let planner = role("planner");
        let builder = role("builder");
        let notes = role("notes");
        let unusual = role("r\u{f4}le \"x\" \\u{202e}y");
        local.shutdown();

        assert_eq!(planner.command, "claude\\t--model sonnet", "shown escaped");
        assert_eq!(
            builder.command, "echo a\\tb \"quoted\"",
            "a literal backslash-t and quotes are shown as written"
        );
        assert_eq!(
            notes.command, "first line\\nsecond line",
            "a multi-line command is shown escaped"
        );
        assert_eq!(unusual.command, "cat", "the name is found shown escaped");
    }

    /// A daemon from an older release, run from its own binary in a private
    /// directory, and killed by its own pid when the test ends — never by a
    /// pattern another daemon on the machine could match (CLAUDE.md rule 12).
    #[cfg(unix)]
    struct OlderDaemon {
        child: std::process::Child,
        dir: std::path::PathBuf,
        socket: std::path::PathBuf,
    }

    #[cfg(unix)]
    impl OlderDaemon {
        /// `None` when `DOT_AGENT_DECK_OLDER_DAEMON_BIN` is unset, so the test
        /// that needs one can print `SKIP:` and return.
        fn start(tag: &str) -> Option<Self> {
            let binary = std::env::var_os("DOT_AGENT_DECK_OLDER_DAEMON_BIN")?;
            let (dir, socket) = scratch_socket(tag);
            let home = dir.join("home");
            std::fs::create_dir_all(&home).expect("create the sandbox home");
            let child = std::process::Command::new(binary)
                .args(["daemon", "serve"])
                .env("HOME", &home)
                .env("DOT_AGENT_DECK_ATTACH_SOCKET", &socket)
                .env("DOT_AGENT_DECK_SOCKET", dir.join("h"))
                .env("DOT_AGENT_DECK_STATE_DIR", dir.join("state"))
                .env("DOT_AGENT_DECK_SESSION", dir.join("session.toml"))
                .env("DOT_AGENT_DECK_SCHEDULES", dir.join("schedules.toml"))
                .env("DOT_AGENT_DECK_LOG", dir.join("deck.log"))
                .env("DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS", "0")
                .env("DOT_AGENT_DECK_EXPERIMENTAL", "0")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("spawn the older daemon");
            let daemon = Self { child, dir, socket };
            let deadline = Instant::now() + Duration::from_secs(20);
            while !daemon.socket.exists() {
                assert!(
                    Instant::now() < deadline,
                    "the older daemon never bound {}",
                    daemon.socket.display()
                );
                std::thread::sleep(Duration::from_millis(50));
            }
            Some(daemon)
        }
    }

    #[cfg(unix)]
    impl Drop for OlderDaemon {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Issue #1472, against a REAL daemon from an older release rather than a
    /// scripted reply: the pairing the maintainer hit, where `PROTOCOL_VERSION`
    /// matches and a declared compatibility break the older build lacks
    /// separates the two.
    ///
    /// Opt-in, because CI has no older binary to hand it: point
    /// `DOT_AGENT_DECK_OLDER_DAEMON_BIN` at an installed release that predates
    /// this build's newest `CONTRACT_BREAKS` entry. Without it the test prints
    /// `SKIP:` and returns.
    #[cfg(unix)]
    #[tokio::test]
    async fn connect_anyway_connects_a_real_older_daemon_refused_over_a_contract_break() {
        let Some(older) = OlderDaemon::start("older") else {
            eprintln!(
                "SKIP: set DOT_AGENT_DECK_OLDER_DAEMON_BIN to an older release's binary to run this"
            );
            return;
        };
        let _guard = AllowanceGuard::acquire();
        let links = DaemonLinks::default();
        let endpoint = Endpoint::Local(LocalEndpoint::at(&older.socket));

        let refused = snapshot_of(&endpoint, &links).await;
        assert_eq!(
            refused.connection.status,
            ConnectionStatus::Incompatible,
            "the older daemon must be refused first, or this is not the reported pairing: {:?}",
            refused.connection.error
        );
        assert!(
            refused.connection.build_stamp_mismatch_only,
            "a contract break with an equal protocol is what offers Connect anyway: {:?}",
            refused.connection.error
        );

        let connected = connect_anyway(&links, &endpoint).await;

        assert_eq!(
            connected.connection.status,
            ConnectionStatus::Connected,
            "Connect anyway must connect: {:?}",
            connected.connection.error
        );
        assert_eq!(connect_anyway_failure(&connected.connection), None);
        assert!(
            connected
                .connection
                .error
                .as_deref()
                .is_some_and(|caveat| caveat.contains("Connected anyway for this session")),
            "the mismatch stays on screen after connecting: {:?}",
            connected.connection.error
        );

        // And the user can work with it: an agent started through the link is
        // listed on the next snapshot.
        let daemon = links.trusted(&endpoint).await.expect("the connected link");
        let agent_id = daemon
            .client
            .start_agent(dot_agent_deck::daemon_client::StartAgentOptions {
                command: Some("cat".into()),
                ..Default::default()
            })
            .await
            .expect("start an agent on the older daemon");
        let listed = snapshot_of(&endpoint, &links).await;
        assert!(
            listed.agents.iter().any(|agent| agent.id == agent_id),
            "the agent started on the older daemon is listed: {:?}",
            listed
                .agents
                .iter()
                .map(|agent| &agent.id)
                .collect::<Vec<_>>()
        );
        daemon
            .client
            .stop_agent(&agent_id)
            .await
            .expect("stop the agent");
    }

    /// Scenario: a deck one declared break behind is refused while a different deck is selected. Connect anyway handshakes and lists the refused deck, returns its identity and reports no failure; the selected deck receives no protected request.
    #[cfg(unix)]
    #[tokio::test]
    async fn connect_anyway_connects_the_refused_deck_and_reports_no_failure() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let _guard = AllowanceGuard::acquire();
        let selected = SwappedDeck::start("ca-selected", matching_hello());
        let _local_deck = crate::local_deck::test_override::point_local_deck_at(&selected.socket);
        crate::dto::apply_settings_selection(&crate::settings::DesktopSettings::default());
        let (dir, socket) = scratch_socket("ca-ok");
        let listener = bind_trusted(&socket);
        let listing = AttachResponse::agent_records(vec![listed_agent("agent-a", "pane-a")]);
        let daemon = tokio::spawn(scripted_daemon_sequence(
            listener,
            vec![
                hello_from_a_deck_one_declared_break_behind(),
                hello_from_a_deck_one_declared_break_behind(),
                listing,
            ],
        ));
        let links = DaemonLinks::default();
        let endpoint = Endpoint::Local(LocalEndpoint::at(&socket));

        let refused = snapshot_of(&endpoint, &links).await;
        assert_eq!(refused.connection.status, ConnectionStatus::Incompatible);

        let connected = connect_anyway(&links, &endpoint).await;
        let sent_to_selected = selected.protected_sent();
        selected.shutdown();
        assert_eq!(connected.connection.status, ConnectionStatus::Connected);
        assert_eq!(
            connected.connection.deck_id,
            deck_wire_id(&endpoint),
            "Connect anyway must answer for the refused deck"
        );
        assert_eq!(connected.connection.socket_path, endpoint.describe());
        assert!(
            sent_to_selected.is_empty(),
            "Connect anyway sent the selected deck {sent_to_selected:?}"
        );
        assert_eq!(connected.agents.len(), 1, "the deck's agents are listed");
        assert_eq!(connect_anyway_failure(&connected.connection), None);
        assert_eq!(daemon.await.expect("no panic"), 3);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Issue #1472: a deck that stopped answering by the time the user
    /// confirmed is reported, in words that say what to do — never announced
    /// as connected, and never pointed at a Reconnect that retries another deck.
    #[cfg(unix)]
    #[tokio::test]
    async fn connect_anyway_reports_a_deck_that_stopped_answering() {
        let _guard = AllowanceGuard::acquire();
        let (dir, socket) = scratch_socket("ca-gone");
        let links = DaemonLinks::default();

        let snapshot = connect_anyway(&links, &Endpoint::Local(LocalEndpoint::at(&socket))).await;

        assert_eq!(snapshot.connection.status, ConnectionStatus::Disconnected);
        let failure = connect_anyway_failure(&snapshot.connection).expect("a failure is reported");
        assert!(failure.contains("did not respond"), "{failure}");
        assert!(failure.contains("keeps trying"), "{failure}");
        // The deck's watcher retries it on its own, so the sentence says that
        // rather than sending the user to a button.
        assert!(!failure.contains("Reconnect"), "{failure}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Issue #1472: the allowance never reaches a protocol difference, so a
    /// deck that turned out to speak another protocol is reported as one the
    /// button cannot help with rather than left looking refused for no reason.
    #[cfg(unix)]
    #[tokio::test]
    async fn connect_anyway_reports_a_protocol_difference_it_cannot_get_past() {
        let _guard = AllowanceGuard::acquire();
        let (dir, socket) = scratch_socket("ca-proto");
        let listener = bind_trusted(&socket);
        let daemon = tokio::spawn(scripted_daemon_sequence(
            listener,
            vec![AttachResponse::hello(PROTOCOL_VERSION + 1)],
        ));
        let links = DaemonLinks::default();

        let snapshot = connect_anyway(&links, &Endpoint::Local(LocalEndpoint::at(&socket))).await;

        assert_eq!(snapshot.connection.status, ConnectionStatus::Incompatible);
        assert!(!snapshot.connection.build_stamp_mismatch_only);
        let failure = connect_anyway_failure(&snapshot.connection).expect("a failure is reported");
        assert!(failure.contains("cannot get past"), "{failure}");
        assert_eq!(daemon.await.expect("no panic"), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    // -- issue #1490: why a deck is not connected ----------------------------

    /// The `disconnectedReason` a snapshot carries, as the webview reads it.
    fn reason_json(snapshot: &DesktopSnapshot) -> serde_json::Value {
        serde_json::to_value(snapshot).expect("serialize the snapshot")["connection"]
            ["disconnectedReason"]
            .clone()
    }

    /// Nothing listening at a local deck's socket: no daemon runs there, so
    /// the deck offers Start daemon, and names this machine as its host.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_local_deck_with_nothing_listening_offers_start_daemon() {
        let (dir, socket) = scratch_socket("i1490-absent");
        let links = DaemonLinks::default();
        let snapshot = snapshot_of(&Endpoint::Local(LocalEndpoint::at(&socket)), &links).await;

        assert_eq!(snapshot.connection.status, ConnectionStatus::Disconnected);
        let reason = reason_json(&snapshot);
        assert_eq!(reason["kind"], "not-running");
        assert_eq!(reason["action"], "start-daemon");
        assert_eq!(reason["host"], "this machine");
        assert_eq!(reason["message"], "No daemon is running on this machine.");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A daemon is listening and the handshake fails: it is running and the app
    /// is not connected to it, so the deck offers Reconnect, never Start daemon.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_local_deck_whose_daemon_fails_the_handshake_offers_reconnect() {
        let (dir, socket) = scratch_socket("i1490-live");
        let listener = bind_trusted(&socket);
        // Accepts every connection and hangs up without a reply.
        let daemon = tokio::spawn(async move {
            loop {
                let Ok((stream, _peer)) = listener.accept().await else {
                    break;
                };
                drop(stream);
            }
        });
        let links = DaemonLinks::default();
        let snapshot = snapshot_of(&Endpoint::Local(LocalEndpoint::at(&socket)), &links).await;

        assert_eq!(snapshot.connection.status, ConnectionStatus::Disconnected);
        let reason = reason_json(&snapshot);
        assert_eq!(reason["kind"], "running-not-connected");
        assert_eq!(reason["action"], "reconnect");
        assert_eq!(reason["host"], "this machine");
        daemon.abort();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A remote deck answers from what its watcher stored: before the first
    /// answer it cannot tell (Reconnect), then the host's own answer — not
    /// running (Start daemon), running (Reconnect), or unreachable (Reconnect,
    /// saying why). The host is the deck's `user@host[:port]`.
    #[tokio::test]
    async fn a_remote_deck_carries_the_reason_its_host_gave() {
        use dot_agent_deck::daemon_client::RemoteEndpoint;
        use dot_agent_deck::daemon_start::{StartFailure, StartProblem};
        use dot_agent_deck::remote_tunnel::{Hostname, RemoteSocketPath, SshUser};
        let endpoint = Endpoint::Remote(
            RemoteEndpoint::new(
                Hostname::parse("build-box").unwrap(),
                RemoteSocketPath::parse("/run/deck/attach.sock").unwrap(),
            )
            .with_user(SshUser::parse("deploy").unwrap())
            .with_port(2222),
        );
        let links = DaemonLinks::default();
        let snapshot_for = |reason: &DisconnectedReason| {
            reason_json(&disconnected_snapshot_because(&endpoint, "offline", reason))
        };

        let unchecked = snapshot_for(&links.disconnected_reason(&endpoint).await);
        assert_eq!(unchecked["kind"], "unknown");
        assert_eq!(unchecked["failure"], "not-checked-yet");
        assert_eq!(unchecked["action"], "reconnect");
        assert_eq!(unchecked["host"], "deploy@build-box:2222");

        links.store_reason(&endpoint, DisconnectedReason::NotRunning);
        let not_running = snapshot_for(&links.disconnected_reason(&endpoint).await);
        assert_eq!(not_running["kind"], "not-running");
        assert_eq!(not_running["action"], "start-daemon");
        assert_eq!(
            not_running["message"],
            "No daemon is running on deploy@build-box:2222."
        );

        links.store_reason(&endpoint, DisconnectedReason::RunningNotConnected);
        let running = snapshot_for(&links.disconnected_reason(&endpoint).await);
        assert_eq!(running["kind"], "running-not-connected");
        assert_eq!(running["action"], "reconnect");

        links.store_reason(
            &endpoint,
            DisconnectedReason::Unknown(StartProblem {
                failure: StartFailure::HostUnreachable,
                message: "The app cannot reach deploy@build-box:2222 over ssh.".into(),
                detail: Some("Connection timed out".into()),
            }),
        );
        let unreachable = snapshot_for(&links.disconnected_reason(&endpoint).await);
        assert_eq!(unreachable["kind"], "unknown");
        assert_eq!(unreachable["failure"], "host-unreachable");
        assert_eq!(unreachable["action"], "reconnect");
        assert_eq!(
            unreachable["message"],
            "The app cannot reach deploy@build-box:2222 over ssh."
        );
        assert_eq!(unreachable["detail"], "Connection timed out");

        // A fresh answer is not asked for again, so the watcher runs no ssh
        // inside the TTL; a forgotten one reads as unchecked again.
        assert!(!links.refresh_disconnected_reason(&endpoint).await);
        links.forget_reason(&endpoint);
        assert_eq!(
            snapshot_for(&links.disconnected_reason(&endpoint).await)["failure"],
            "not-checked-yet"
        );
    }

    /// A check whose watcher is cancelled while the host is being asked does
    /// not leave the deck marked as checking: the next refresh asks again
    /// rather than returning early forever.
    #[tokio::test]
    async fn a_cancelled_remote_check_does_not_block_the_next_one() {
        use dot_agent_deck::daemon_client::RemoteEndpoint;
        use dot_agent_deck::remote_tunnel::{Hostname, RemoteSocketPath};
        let endpoint = Endpoint::Remote(RemoteEndpoint::new(
            Hostname::parse("build-box").unwrap(),
            RemoteSocketPath::parse("/run/deck/attach.sock").unwrap(),
        ));
        let links = DaemonLinks::default();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let cancelled = tokio::time::timeout(
            Duration::from_millis(100),
            links.refresh_disconnected_reason_with(&endpoint, move |_| {
                let _ = held.recv();
                DisconnectedReason::RunningNotConnected
            }),
        )
        .await;
        assert!(cancelled.is_err(), "the check must still be in flight");
        drop(release);

        assert!(
            links
                .refresh_disconnected_reason_with(&endpoint, |_| DisconnectedReason::NotRunning)
                .await,
            "the next refresh must ask the host"
        );
        assert_eq!(
            links.disconnected_reason(&endpoint).await,
            DisconnectedReason::NotRunning
        );
    }

    /// PR #1623 review: a remote check that began before a start finished
    /// answers about the deck from before the start. Its answer is neither
    /// stored nor reported as new (so no snapshot is emitted for it), and an
    /// unconnected snapshot begun before the start is not emitted either.
    #[tokio::test]
    async fn a_check_begun_before_a_start_is_discarded() {
        use dot_agent_deck::daemon_client::RemoteEndpoint;
        use dot_agent_deck::remote_tunnel::{Hostname, RemoteSocketPath};
        let endpoint = Endpoint::Remote(RemoteEndpoint::new(
            Hostname::parse("build-box").unwrap(),
            RemoteSocketPath::parse("/run/deck/attach.sock").unwrap(),
        ));
        let links = Arc::new(DaemonLinks::default());
        let snapshot_generation = links.reason_generation(&endpoint);

        let (asked, on_host) = std::sync::mpsc::channel::<()>();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let check = tokio::spawn({
            let links = Arc::clone(&links);
            let endpoint = endpoint.clone();
            async move {
                links
                    .refresh_disconnected_reason_with(&endpoint, move |_| {
                        asked.send(()).unwrap();
                        let _ = held.recv();
                        DisconnectedReason::NotRunning
                    })
                    .await
            }
        });
        tokio::task::spawn_blocking(move || on_host.recv().unwrap())
            .await
            .unwrap();
        // The start: `start_and_snapshot` forgets the reason around it.
        links.forget_reason(&endpoint);
        release.send(()).unwrap();

        assert!(
            !check.await.unwrap(),
            "a superseded check must not report a new answer"
        );
        assert_eq!(
            links.disconnected_reason(&endpoint).await,
            DisconnectedReason::not_checked_yet("build-box"),
            "a superseded check must not store its answer"
        );
        let mut emitted = false;
        assert!(!links.if_current(&endpoint, snapshot_generation, || emitted = true));
        assert!(!emitted, "a snapshot begun before the start is not emitted");

        // The check that begins after the start is stored, and reported.
        assert!(
            links
                .refresh_disconnected_reason_with(&endpoint, |_| {
                    DisconnectedReason::RunningNotConnected
                })
                .await
        );
        assert_eq!(
            links.disconnected_reason(&endpoint).await,
            DisconnectedReason::RunningNotConnected
        );
        let current = links.reason_generation(&endpoint);
        assert!(links.if_current(&endpoint, current, || emitted = true));
        assert!(emitted);
    }

    /// PR #1623 review: the deck list's recorded binary, a row with none (the
    /// default install) and a failed lookup are three answers, not two — a
    /// failed lookup must not run the default path and call a Homebrew install
    /// "not installed".
    #[test]
    fn a_failed_deck_list_lookup_is_not_the_default_binary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remotes.toml");
        std::fs::write(
            &path,
            r#"
            [[remotes]]
            name = "brew-box"
            type = "ssh"
            host = "dev@brew-box"
            port = 22
            socket = "/run/user/1000/dot-agent-deck/attach.sock"
            version = "0.44.0"
            added_at = "2026-10-01T00:00:00Z"
            binary = "/opt/homebrew/bin/dot-agent-deck"

            [[remotes]]
            name = "plain-box"
            type = "ssh"
            host = "plain-box"
            port = 22
            socket = "/run/user/1000/dot-agent-deck/attach.sock"
            version = "0.44.0"
            added_at = "2026-10-01T00:00:00Z"
            "#,
        )
        .unwrap();
        let file = dot_agent_deck::remote::RemotesFile::load(&path).unwrap();
        let endpoint_of = |index: usize| {
            Endpoint::Remote(
                crate::decks::row_from_entry(&file.remotes[index])
                    .unwrap()
                    .endpoint()
                    .unwrap(),
            )
        };
        let (brew, plain) = (endpoint_of(0), endpoint_of(1));
        let binary_run = |endpoint: &Endpoint| {
            let Endpoint::Remote(remote) = endpoint else {
                panic!("a remote deck")
            };
            remote_deck_in(endpoint, remote, path.clone()).map(|deck| deck.port.binary())
        };

        assert_eq!(
            binary_run(&brew).unwrap(),
            "/opt/homebrew/bin/dot-agent-deck"
        );
        assert_eq!(
            binary_run(&plain).unwrap(),
            dot_agent_deck::remote::REMOTE_INSTALL_PATH
        );

        // The row is gone, and then the file is unreadable: both fail.
        std::fs::write(&path, "").unwrap();
        assert!(binary_run(&brew).is_err());
        std::fs::write(&path, "[[remotes]\nnot toml").unwrap();
        let error = binary_run(&brew).unwrap_err();

        let problem = deck_list_problem(
            &brew,
            dot_agent_deck::daemon_start::StartFailure::CheckFailed,
            error.clone(),
        );
        assert_eq!(
            problem.failure,
            dot_agent_deck::daemon_start::StartFailure::CheckFailed
        );
        assert_eq!(
            problem.message,
            "The app could not read this deck's entry in the deck list (remotes.toml), so it does not know which dot-agent-deck to run on dev@brew-box."
        );
        assert_eq!(problem.detail, Some(error));
    }

    /// PR #1623 review: a failed start's technical detail reaches the
    /// snapshot as the error's detail, scrubbed, beside its sentence.
    #[test]
    fn a_failed_start_keeps_its_detail() {
        use dot_agent_deck::daemon_start::{StartFailure, StartProblem};
        let endpoint = Endpoint::Local(LocalEndpoint::at("/tmp/dad-i1490.sock"));
        let problem = StartProblem {
            failure: StartFailure::StartFailed,
            message: "Could not start the daemon on this machine.".into(),
            detail: Some("spawn failed: \u{1b}[31mPermission denied".into()),
        };
        let snapshot = failed_start_snapshot(&endpoint, &problem, &DisconnectedReason::NotRunning);
        assert_eq!(
            snapshot.connection.error.as_deref(),
            Some("Could not start the daemon on this machine.")
        );
        let detail = snapshot
            .connection
            .error_detail
            .expect("the detail is kept");
        assert!(detail.contains("Permission denied"), "{detail}");
        assert!(
            !detail.contains('\u{1b}'),
            "the detail is scrubbed: {detail:?}"
        );
    }

    /// A local deck is asked afresh on every snapshot, never through the
    /// remote check.
    #[tokio::test]
    async fn a_local_deck_is_never_asked_over_ssh() {
        let links = DaemonLinks::default();
        let endpoint = Endpoint::Local(LocalEndpoint::at("/nonexistent/dad-i1490.sock"));
        assert!(!links.refresh_disconnected_reason(&endpoint).await);
    }

    /// A connected snapshot carries no reason at all.
    #[test]
    fn a_connected_deck_carries_no_disconnected_reason() {
        let endpoint = Endpoint::Local(LocalEndpoint::at("/tmp/dad-i1490.sock"));
        let info = classify_handshake(
            &AttachResponse::hello(PROTOCOL_VERSION)
                .with_running_agents(RunningAgentsSummary::default()),
            &dot_agent_deck::build_id::local_build_id(),
            BuildMismatchAllowance::Refuse,
        );
        let connection = connection_from_handshake(&endpoint, info);
        assert!(connection.disconnected_reason.is_none());
        let value = serde_json::to_value(&connection).unwrap();
        assert!(value.get("disconnectedReason").is_none());
    }

    // -----------------------------------------------------------------------
    // PRD #1666 part 2 — the held client's requests are admitted on their own
    // connection, by the same classification that admitted the deck.
    // -----------------------------------------------------------------------

    /// The requests a replaced daemon must never be sent once the app has
    /// stopped being able to say it is compatible: every one the held client's
    /// gate covers.
    #[cfg(unix)]
    const PROTECTED_OPS: &[&str] = &[
        "list-agents",
        "subscribe-events",
        "start-agent",
        "start-prepared-agent",
        "prepare-orchestration",
        "attach-stream",
        "list-inbox",
    ];

    /// A deck whose daemon is replaced at its socket right after the app's
    /// first handshake: the first connection is answered by a daemon this build
    /// classifies `Connected`, and every later one by `replacement`, which
    /// otherwise serves what it is asked — a listing, a subscription, a start,
    /// an attach — as a daemon that kept the familiar request variants would.
    /// Every request after the replacement is recorded by its `op`, `Hello`s
    /// apart, which are counted.
    #[cfg(unix)]
    struct SwappedDeck {
        dir: std::path::PathBuf,
        socket: std::path::PathBuf,
        sent_to_replacement: Arc<std::sync::Mutex<Vec<String>>>,
        replacement_hellos: Arc<AtomicUsize>,
        unchecked_protected: Arc<AtomicUsize>,
        server: tokio::task::JoinHandle<()>,
    }

    #[cfg(unix)]
    impl SwappedDeck {
        fn start(tag: &str, replacement: AttachResponse) -> Self {
            use dot_agent_deck::daemon_protocol::{KIND_REQ, KIND_RESP, read_frame, write_frame};
            let (dir, socket) = scratch_socket(tag);
            let listener = bind_trusted(&socket);
            let sent_to_replacement = Arc::new(std::sync::Mutex::new(Vec::new()));
            let replacement_hellos = Arc::new(AtomicUsize::new(0));
            let unchecked_protected = Arc::new(AtomicUsize::new(0));
            let replacement = with_follow_on(replacement);
            let server = {
                let sent = Arc::clone(&sent_to_replacement);
                let hellos = Arc::clone(&replacement_hellos);
                let unchecked = Arc::clone(&unchecked_protected);
                tokio::spawn(async move {
                    let mut swapped = false;
                    // Held so a subscription or an attach stays open while the
                    // test reads what was sent.
                    let mut open = Vec::new();
                    while let Ok((stream, _peer)) = listener.accept().await {
                        let (mut reader, mut writer) = stream.into_split();
                        let mut follow_on = true;
                        let mut checked = false;
                        while std::mem::take(&mut follow_on) {
                            let Ok(Some((KIND_REQ, payload))) = read_frame(&mut reader).await
                            else {
                                break;
                            };
                            let request: serde_json::Value =
                                serde_json::from_slice(&payload).unwrap_or_default();
                            let op = request["op"].as_str().unwrap_or_default().to_string();
                            let reply = if op == "hello" {
                                checked = true;
                                follow_on = request["follow_on"] == true;
                                if swapped {
                                    hellos.fetch_add(1, Ordering::SeqCst);
                                    replacement.clone()
                                } else {
                                    with_follow_on(matching_hello())
                                }
                            } else {
                                if swapped {
                                    if !checked && PROTECTED_OPS.contains(&op.as_str()) {
                                        unchecked.fetch_add(1, Ordering::SeqCst);
                                    }
                                    sent.lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                                        .push(op.clone());
                                }
                                match op.as_str() {
                                    "list-agents" => {
                                        AttachResponse::agent_records(vec![listed_agent(
                                            "replacement-1",
                                            "pane-replacement",
                                        )])
                                    }
                                    "start-agent" => {
                                        AttachResponse::with_id("replacement-started".into())
                                    }
                                    _ => AttachResponse::ok(),
                                }
                            };
                            let encoded = serde_json::to_vec(&reply).expect("serialize the reply");
                            let _ = write_frame(&mut writer, KIND_RESP, &encoded).await;
                        }
                        open.push(writer);
                        swapped = true;
                    }
                })
            };
            Self {
                dir,
                socket,
                sent_to_replacement,
                replacement_hellos,
                unchecked_protected,
                server,
            }
        }

        fn endpoint(&self) -> Endpoint {
            Endpoint::Local(LocalEndpoint::at(&self.socket))
        }

        /// What the replacement was sent that the gate exists to withhold.
        fn protected_sent(&self) -> Vec<String> {
            self.sent_to_replacement
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .filter(|op| PROTECTED_OPS.contains(&op.as_str()))
                .cloned()
                .collect()
        }

        fn unchecked_protected_sent(&self) -> usize {
            self.unchecked_protected.load(Ordering::SeqCst)
        }

        fn shutdown(self) {
            self.server.abort();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// The three replacements the swap pins run against: the same build (the
    /// control, which must be served), the next attach protocol, and the same
    /// protocol one declared contract break behind.
    #[cfg(unix)]
    fn replacements() -> [(&'static str, AttachResponse, bool); 3] {
        let mut newer = matching_hello();
        newer.server_version = Some(PROTOCOL_VERSION + 1);
        [
            ("the same build", matching_hello(), true),
            ("the next attach protocol", newer, false),
            (
                "one declared contract break behind",
                hello_from_a_deck_one_declared_break_behind(),
                false,
            ),
        ]
    }

    /// Scenario: the app classifies a deck `Connected`, and before the deck
    /// watcher subscribes to its events the daemon at the socket is replaced —
    /// by one on the next attach protocol, or by one on the same protocol a
    /// declared contract break behind. The watcher's subscription, on the link
    /// that still holds the first daemon's classification, is refused and the
    /// replacement is sent no subscription; replaced by the same build, the
    /// subscription goes through on the connection that answered its Hello.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_watcher_subscription_after_a_swap_sends_the_replacement_nothing() {
        let _guard = AllowanceGuard::acquire();
        for (name, replacement, served) in replacements() {
            let deck = SwappedDeck::start("gf2-sub", replacement);
            let links = DaemonLinks::default();
            let endpoint = deck.endpoint();

            // The watcher's own two steps, in its order (`spawn_deck_watcher`).
            let daemon = links.trusted(&endpoint).await.expect("the first daemon");
            daemon
                .require_compatible()
                .expect("precondition: the first daemon is compatible");
            let subscription =
                bounded_reply("SubscribeEvents", daemon.client.subscribe_events()).await;
            let protected = deck.protected_sent();
            let hellos = deck.replacement_hellos.load(Ordering::SeqCst);
            let unchecked = deck.unchecked_protected_sent();
            deck.shutdown();

            assert_eq!(
                unchecked, 0,
                "{name}: subscription on an unchecked connection"
            );
            assert!(
                hellos > 0,
                "{name}: precondition: the subscription went to the replacement"
            );
            if served {
                assert!(subscription.is_ok(), "{name}: {:?}", subscription.err());
                assert_eq!(protected, vec!["subscribe-events".to_string()], "{name}");
            } else {
                assert!(
                    subscription.is_err(),
                    "{name}: the watcher subscribed to a daemon the app would refuse"
                );
                assert_eq!(
                    protected,
                    Vec::<String>::new(),
                    "{name}: the replacement was sent a protected request"
                );
            }
        }
    }

    /// Scenario: the app classifies a deck `Connected`, and the daemon at the
    /// socket is replaced before the snapshot lists its agents — by one on the
    /// next attach protocol, or one a declared contract break behind. The
    /// listing is refused and never sent, the snapshot shows no agents, and the
    /// next snapshot shows the deck refused rather than connected; replaced by
    /// the same build, the replacement's agent is listed on a checked connection.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_snapshot_listing_after_a_swap_sends_the_replacement_nothing() {
        let _guard = AllowanceGuard::acquire();
        for (name, replacement, served) in replacements() {
            let deck = SwappedDeck::start("gf2-list", replacement);
            let links = DaemonLinks::default();
            let endpoint = deck.endpoint();

            let first = snapshot_of(&endpoint, &links).await;
            let second = snapshot_of(&endpoint, &links).await;
            let protected = deck.protected_sent();
            let hellos = deck.replacement_hellos.load(Ordering::SeqCst);
            let unchecked = deck.unchecked_protected_sent();
            deck.shutdown();

            assert!(hellos > 0, "{name}: the listing checked the replacement");
            assert_eq!(unchecked, 0, "{name}: listing on an unchecked connection");
            if served {
                assert_eq!(
                    first.connection.status,
                    ConnectionStatus::Connected,
                    "{name}"
                );
                assert_eq!(first.agents.len(), 1, "{name}");
                assert!(protected.contains(&"list-agents".to_string()), "{name}");
            } else {
                assert_ne!(
                    first.connection.status,
                    ConnectionStatus::Connected,
                    "{name}: the replacement's listing was shown under the first daemon's \
                     classification"
                );
                assert!(first.agents.is_empty(), "{name}");
                assert_eq!(
                    second.connection.status,
                    ConnectionStatus::Incompatible,
                    "{name}: the next snapshot classifies the replacement"
                );
                assert_eq!(
                    protected,
                    Vec::<String>::new(),
                    "{name}: the replacement was sent a protected request"
                );
            }
        }
    }

    /// Scenario: the user presses Start in the New agent dialog on a deck the
    /// app has just classified `Connected`, and the daemon at the socket is
    /// replaced between that handshake and the start — by one on the next
    /// attach protocol, or one a declared contract break behind. The start is
    /// refused and the replacement starts nothing; replaced by the same build,
    /// the agent starts there on the connection that answered its Hello.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_new_agent_start_after_a_swap_sends_the_replacement_nothing() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let _guard = AllowanceGuard::acquire();
        for (name, replacement, served) in replacements() {
            let deck = SwappedDeck::start("gf2-start", replacement);
            let _local_deck = crate::local_deck::test_override::point_local_deck_at(&deck.socket);
            crate::dto::apply_settings_selection(&crate::settings::DesktopSettings::default());
            let state = crate::terminal::DesktopState::default();
            let wire = deck_wire_id(&deck.endpoint());

            let started = crate::start_agent_action(&state, &wire, plain_start("gf2-new")).await;
            let protected = deck.protected_sent();
            let hellos = deck.replacement_hellos.load(Ordering::SeqCst);
            let unchecked = deck.unchecked_protected_sent();
            deck.shutdown();

            assert_eq!(unchecked, 0, "{name}: start on an unchecked connection");
            assert!(
                hellos > 0,
                "{name}: precondition: the start went to the replacement"
            );
            if served {
                assert!(started.is_ok(), "{name}: {:?}", started.err());
                assert_eq!(protected, vec!["start-agent".to_string()], "{name}");
            } else {
                assert!(
                    started.is_err(),
                    "{name}: New agent started an agent on a daemon the app would refuse"
                );
                assert_eq!(
                    protected,
                    Vec::<String>::new(),
                    "{name}: the replacement was sent a protected request"
                );
            }
        }
    }

    /// Scenario: with Connect anyway chosen for the session, the snapshot lists agents and New agent starts on a replacement one declared contract break behind, each on a checked connection. A replacement on the next protocol is still refused, and a second deck on that protocol receives no listing, subscription or start under the session allowance.
    #[cfg(unix)]
    #[tokio::test]
    async fn connect_anyway_admits_the_requests_of_a_deck_a_break_behind() {
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let _guard = AllowanceGuard::acquire();
        allow_build_mismatch_this_session();
        for (name, replacement, _) in replacements() {
            let protocol_mismatch = replacement.server_version != Some(PROTOCOL_VERSION);
            let deck = SwappedDeck::start("gf2-allow", replacement);
            let _local_deck = crate::local_deck::test_override::point_local_deck_at(&deck.socket);
            crate::dto::apply_settings_selection(&crate::settings::DesktopSettings::default());
            let state = crate::terminal::DesktopState::default();
            let endpoint = deck.endpoint();

            let snapshot = snapshot_of(&endpoint, &state.daemon).await;
            let started = crate::start_agent_action(
                &state,
                &deck_wire_id(&endpoint),
                plain_start("gf2-allow"),
            )
            .await;
            let protected = deck.protected_sent();
            let unchecked = deck.unchecked_protected_sent();
            deck.shutdown();

            assert_eq!(
                unchecked, 0,
                "{name}: allowed request on an unchecked connection"
            );
            if protocol_mismatch {
                assert_ne!(snapshot.connection.status, ConnectionStatus::Connected);
                assert!(snapshot.agents.is_empty());
                assert!(
                    started.is_err(),
                    "Connect anyway must not bypass the replacement protocol"
                );
                assert!(
                    protected.is_empty(),
                    "the protocol replacement received {protected:?}"
                );
                continue;
            }
            assert_eq!(snapshot.connection.status, ConnectionStatus::Connected);
            assert_eq!(
                snapshot.agents.len(),
                1,
                "the replacement's agent is listed"
            );
            assert!(started.is_ok(), "{:?}", started.err());
            assert_eq!(
                protected,
                vec!["list-agents".to_string(), "start-agent".to_string()]
            );
        }

        let mut newer = matching_hello();
        newer.server_version = Some(PROTOCOL_VERSION + 1);
        let other = SwappedDeck::start("gf2-other-protocol", newer);
        let links = DaemonLinks::default();
        let endpoint = other.endpoint();
        let daemon = links
            .trusted(&endpoint)
            .await
            .expect("the other deck initially matches");
        daemon
            .require_compatible()
            .expect("the other deck is held as compatible");
        let listed = daemon.client.list_agents_detailed().await;
        let subscribed = daemon.client.subscribe_events().await;
        let started = daemon.client.start_agent(Default::default()).await;
        let protected = other.protected_sent();
        let hellos = other.replacement_hellos.load(Ordering::SeqCst);
        other.shutdown();
        assert_eq!(
            hellos, 3,
            "each request checks the other deck's replacement"
        );
        assert!(
            listed.is_err(),
            "the session allowance leaked to another deck's protocol"
        );
        assert!(
            subscribed.is_err(),
            "the session allowance let another protocol subscribe"
        );
        assert!(
            started.is_err(),
            "the session allowance let another protocol start"
        );
        assert!(
            protected.is_empty(),
            "the other protocol received {protected:?}"
        );
    }
}
