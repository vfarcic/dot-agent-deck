//! PRD #741 M10 — `Test connection`, per endpoint, in settings.
//!
//! It exercises the whole transport stack — resolve the endpoint, open the
//! tunnel, speak `Hello`, classify the answer — without any screen having to
//! work first, which is what makes it the early user-testable milestone and
//! also the thing that says whether M5 and M6 got it right.
//!
//! # Every outcome is a distinct named state
//!
//! [`EndpointTestState`] has twelve variants and not one of them is "failed".
//! That is the whole design: "your ssh config has never seen this host's key"
//! and "the deck over there is not running" and "this build and that daemon
//! disagree about the wire" are three different things for a user to do next,
//! and collapsing them into one red banner is how a user ends up re-typing a
//! hostname that was never wrong. Two of the twelve — [`EndpointTestState::UnknownDeck`]
//! and [`EndpointTestState::NoRemoteSocket`] — are `SelectionFallback`'s own
//! two cases, reported honestly rather than as "connected to local".
//!
//! # The three things M6 and the audit left here
//!
//! 1. **Socket discovery.** A remote attach socket path cannot be derived:
//!    OpenSSH expands neither `~` nor an environment variable on the remote side
//!    of `-L`, and the far host's `XDG_RUNTIME_DIR` and uid are not knowable
//!    from here. So this probe asks, over the round trip it is making anyway —
//!    see `remote_tunnel::REMOTE_SOCKET_PROBE` — and, once a daemon has
//!    answered the handshake at that path (issue #2663,
//!    `dot_agent_deck::remote_test::socket_to_record`, the rule `remote test`
//!    records by), hands it back for the panel to write into the row, so the
//!    next connection needs no probe. Discovery's fallback rungs print a
//!    computed path even when nothing listens there, so a path no daemon
//!    answered at is not handed back.
//!    **The write-back is the webview's**, deliberately: `useDesktopSettings`
//!    already serialises the document's read-modify-write, and a second writer
//!    in Rust would race it. Since [#828](https://github.com/vfarcic/dot-agent-deck/issues/828)
//!    such a race loses only a genuine same-field conflict, but one writer
//!    per process is still the simpler thing to reason about.
//!
//! 2. **The `ssh -G` disclosure.** `remote_tunnel`'s audit **A3** is a residual
//!    the argv cannot close: `ClearAllForwardings` would clear our own `-L`, and
//!    OpenSSH has no per-direction alternative, so the user's `LocalForward`,
//!    `RemoteForward` and `DynamicForward` are inherited for the tunnel's whole
//!    life. `remote doctor` refuses to *create* such a forward and calls it a
//!    criterion violation; the tunnel makes the same exposure for orders of
//!    magnitude longer and has said nothing. This is the one place a user can
//!    find out what their own ssh config is doing on their behalf.
//!
//!    The **host-key sources** ride the same resolution (PRD #741 final audit
//!    **F2**). `forced_options` forces `StrictHostKeyChecking=yes` onto both
//!    hops, which forces the *check*; `KnownHostsCommand`, `UserKnownHostsFile`
//!    and `GlobalKnownHostsFile` are inherited, so where ssh looks for the key
//!    it is strict about stays the user's config's to decide. Forcing those
//!    too was measured to work and deliberately not done — it breaks the CA and
//!    inventory fleets `KnownHostsCommand` exists for — so the answer is the
//!    same one A3 got: disclose it. The `ssh -G` run was already happening.
//!
//! 3. **`SelectionFallback`, reported honestly.** See above.
//!
//! # What it does not leave behind
//!
//! A probe may be run against a deck that is not the selection, so the lease it
//! takes is released before it returns unless the tested endpoint *is* the
//! selection — rule 3 of `endpoint_tunnels`. The generated `-F` config is a
//! [`ProbeConfig`], removed on drop and swept by `reap_orphaned_tunnels` if a
//! SIGKILL lands between the two.

use serde::Serialize;

use dot_agent_deck::daemon_client::Endpoint;
use dot_agent_deck::daemon_protocol::PROTOCOL_VERSION;

use crate::daemon_bridge::{DECK_REPLY_TIMEOUT, HandshakeInfo, hello_or_failure};
use crate::dto::{ConnectionStatus, safe_display_text};
use crate::endpoint_tunnels::EndpointTunnels;
use crate::settings::{
    ALL_SELECTION_TOKEN, DesktopSettings, EndpointId, LOCAL_SELECTION_TOKEN, RemoteEndpointSettings,
};

/// What a `Test connection` found, as one named state. Moved to the main
/// crate with its classifiers (issue #2663), so `dot-agent-deck remote test`
/// and this panel classify with one copy; the serde names are unchanged.
pub use dot_agent_deck::remote_test::EndpointTestState;

/// What a `Test connection` reports back.
///
/// Every text field that carries bytes this app did not write is scrubbed
/// through [`safe_display_text`] — control **and** bidi. Enumerated, because
/// the wider claim that used to stand here ("every text field") was false for
/// two of them and a reader would have used it to judge a *new* render site
/// safe (PRD #741 final audit **F4**):
///
/// - `deck`, `detail`, `forwards`, `known_hosts`, `message` and
///   `daemon_build_version` — scrubbed at every assignment. The last two carry
///   the **remote** daemon's `build_version`, which is an unvalidated
///   `Option<String>` on the wire, so they need it most and had it least.
/// - `remedy` is built from validated ASCII newtypes, and `discovered_socket`
///   is a `RemoteSocketPath` whose charset is `[A-Za-z0-9._/-]`. Neither can
///   hold a control or bidi byte, so neither is scrubbed.
/// - `endpoint_id`, the versions and the counts are not text this app renders
///   as prose.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointTestReport {
    /// The `Selection` token this report is about: `local`, or a row's id.
    pub endpoint_id: String,
    /// How the deck is named to a user — `RemoteEndpoint::describe`, or the
    /// local socket path.
    pub deck: String,
    pub state: EndpointTestState,
    /// Whether [`Self::state`] means the deck is usable right now.
    ///
    /// Emitted beside the state rather than derived in the webview, so the
    /// twelve-way classification stays in one place: a panel that decided for
    /// itself which states count as success would be a second copy of that
    /// judgement, and the first new state would leave the two disagreeing.
    ///
    /// Stamped once, by [`Self::sealed`] on the way out of [`test_endpoint`],
    /// rather than maintained beside each of the nine assignments to
    /// [`Self::state`] — a derived field kept in step by hand is a derived field
    /// that eventually is not.
    pub ok: bool,
    /// One sentence saying what happened, in the user's terms.
    pub message: String,
    /// A command to run, when there is one. Today only the host-key state has
    /// one, and it is the endpoint's own — the bastion and the port survive,
    /// which is M5 audit A5's fix.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remedy: Option<String>,
    /// ssh's own words, scrubbed. Absent when there were none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The remote attach socket path this probe learned, when it learned one
    /// AND a daemon answered the handshake at it (issue #2663). The panel
    /// writes it into the row; see the module docs for why the write-back is
    /// not made here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discovered_socket: Option<String>,
    /// The host's platform, when the row's was missing or wrong (PRD #2829).
    /// The panel writes it into the row, as `remote test` records it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<&'static str>,
    /// The deck this probe found on a Windows host whose row names none, for
    /// the panel to write back too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub windows_binary: Option<String>,
    /// Whether [`Self::forwards`] and [`Self::known_hosts`] are answers or
    /// absences. `false` means the `ssh -G` resolution did not run or could not
    /// be read — which is not the same claim as "there are none", and the panel
    /// must not render it as one.
    ///
    /// One flag for both lists because there is one fact behind them: a single
    /// `ssh -G` either ran and parsed or it did not. A second boolean written
    /// from the same expression is a derived field kept in step by hand, which
    /// is the shape [`Self::ok`] above exists to avoid.
    pub disclosure_known: bool,
    /// The forwards this endpoint's tunnel will inherit from the user's ssh
    /// config, one readable line each. Empty **and** `disclosure_known` is the
    /// only combination that means "none".
    ///
    /// Complete as of PRD #741 final audit **F1**: `parse_ssh_g` keeps a
    /// forward line it cannot split rather than dropping it, so this list is
    /// never quietly shorter than what ssh resolved.
    pub forwards: Vec<String>,
    /// Where ssh resolved the host keys it checks this endpoint against, one
    /// readable line each (PRD #741 final audit **F2**).
    ///
    /// Additive context rather than a claim: an empty list under
    /// `disclosure_known` means ssh named no source — which for a local deck
    /// means no `ssh -G` was run at all — and the panel renders nothing rather
    /// than asserting that no host-key file is configured.
    pub known_hosts: Vec<String>,
    pub client_protocol_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_protocol_version: Option<u32>,
    pub client_build_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon_build_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running_agent_count: Option<usize>,
}

impl EndpointTestReport {
    /// Bring [`Self::ok`] into step with [`Self::state`]. The one exit.
    fn sealed(mut self) -> Self {
        self.ok = self.state.is_ok();
        self
    }

    /// A report carrying nothing but an identity and a verdict — the base every
    /// path below fills in.
    fn new(endpoint_id: &str, deck: String, state: EndpointTestState, message: String) -> Self {
        Self {
            endpoint_id: endpoint_id.to_string(),
            deck,
            state,
            // Stamped by [`Self::sealed`], which is the one exit and the only
            // place that knows the deck's build-stamp policy. `false` here is a
            // placeholder, not a verdict.
            ok: false,
            message,
            remedy: None,
            detail: None,
            discovered_socket: None,
            platform: None,
            windows_binary: None,
            disclosure_known: false,
            forwards: Vec::new(),
            known_hosts: Vec::new(),
            client_protocol_version: PROTOCOL_VERSION,
            server_protocol_version: None,
            client_build_version: dot_agent_deck::build_id::local_build_id(),
            daemon_build_version: None,
            running_agent_count: None,
        }
    }
}

/// Classify a handshake this build already took (PRD #741 M10).
///
/// Pure, and written over [`HandshakeInfo`] rather than over an
/// `AttachResponse`, so it reuses `daemon_bridge`'s classifier instead of
/// growing a second one that could disagree with the connection banner about
/// the same daemon. The split it adds on top is the one a *test* needs and a
/// banner does not: the banner has one "incompatible", and a user pressing
/// Test connection needs to know whether the wire disagreed (nothing to be done
/// from here) or only the stamps did (overridable on the connection screen).
pub(crate) fn state_from_handshake(info: &HandshakeInfo) -> EndpointTestState {
    if info.status == ConnectionStatus::Connected && info.error.is_none() {
        return EndpointTestState::Reachable;
    }
    // A refused Hello is named before its protocol number is read: a refusal
    // such as `AttachResponse::err("busy")` carries none, or another one, and
    // `remote test` calls it HandshakeRefused either way (issue #2663).
    if info.hello_refused {
        return EndpointTestState::HandshakeRefused;
    }
    if info.build_stamp_mismatch_only {
        return EndpointTestState::ContractDiffers;
    }
    if info.server_protocol_version != Some(PROTOCOL_VERSION) {
        return EndpointTestState::ProtocolRefused;
    }
    EndpointTestState::HandshakeRefused
}

/// Classify a transport failure into one of the named states (PRD #741 M10).
/// The main crate's, shared with `remote test` (issue #2663).
#[cfg(unix)]
pub(crate) use dot_agent_deck::remote_test::state_from_tunnel_error;

/// One sentence per state, in the user's terms and naming the deck: the main
/// crate's sentences (issue #2663), spoken as "this app", with the sentence
/// `daemon_bridge`'s classifier wrote for a refused handshake when there is
/// one.
fn message_for(state: EndpointTestState, deck: &str, info: Option<&HandshakeInfo>) -> String {
    dot_agent_deck::remote_test::message_for(
        state,
        deck,
        info.and_then(|info| info.error.as_deref()),
        dot_agent_deck::remote_test::Speaker::App,
    )
}

/// Fill a report's handshake half from a classified `Hello`.
///
/// Issue #801 took the `StampPolicy` parameter out with the policy itself: the
/// verdict no longer depends on the deck's kind, because the stamp no longer
/// decides anything and a declared contract break refuses either kind.
fn apply_handshake(report: &mut EndpointTestReport, info: &HandshakeInfo) {
    report.state = state_from_handshake(info);
    // Scrubbed here rather than trusted from `HandshakeInfo` (PRD #741 final
    // audit **F4**). Three of the states below take their sentence verbatim
    // from `info.error`, which `daemon_bridge` builds with `safe_message` —
    // general category `Cc` only — around the **remote** daemon's
    // `build_version`, an unvalidated `Option<String>` on the wire. `Cf`, the
    // bidi controls, passes straight through that. Issue #801 bounded the other
    // unvalidated string in that sentence at its own render
    // (`daemon_bridge::named_breaks`, which prints no byte outside the declared
    // charset), and left `build_version` where F4 found it — so this scrub is
    // still what stands between a hostile stamp and this panel.
    //
    // `strip_control_and_bidi` removes rather than escapes, so scrubbing a
    // string that is already scrubbed — `deck` is — changes nothing.
    report.message = safe_display_text(message_for(report.state, &report.deck, Some(info)));
    // The handshake's technical half — break names, protocol numbers, builds —
    // goes where the panel already shows a transport failure's details, so the
    // sentence above stays in the user's terms (CLAUDE.md rule 21). Scrubbed
    // for the same reason as the message: it carries the peer's stamp.
    if report.detail.is_none() {
        report.detail = info.error_detail.clone().map(safe_display_text);
    }
    report.server_protocol_version = info.server_protocol_version;
    report.daemon_build_version = info.daemon_build_version.as_deref().map(safe_display_text);
    report.running_agent_count = info.running_agent_count;
}

/// Run a `Test connection` against the deck `selection` names.
///
/// `selection` is a [`crate::settings::Selection`] token: `local`, or a row's
/// id. Taking the token rather than an endpoint is what lets the two
/// `SelectionFallback` states — a row that is gone, a row with no socket — be
/// reported as themselves.
///
/// **`all` is not one of them, and it has a sentence of its own** (PRD #742 M6).
/// A probe tests one deck and the fleet token names a set, so there is nothing
/// to probe. `EndpointId::parse` refuses the reserved word, so the malformed-
/// token arm below already answered it *safely* — but with "that deck is no
/// longer in this settings document", which is untrue twice over: All Decks is
/// not a deck and it has not gone anywhere. The state stays `UnknownDeck`,
/// because no probe was made and the report carries no deck; only the sentence
/// changes, and a caller reaching here is told what to do instead.
///
/// The panel disables **Test connection** under a fleet selection, so this is
/// the answer for a client that asks anyway rather than the one a user meets.
pub(crate) async fn test_endpoint(
    settings: &DesktopSettings,
    selection: &str,
    tunnels: &EndpointTunnels,
) -> EndpointTestReport {
    // PRD #741 M8: no policy is decided here. It was, from the selection token,
    // which made this a third spelling of a rule `StampPolicy::for_endpoint`
    // already owns — the same one-implementation-three-callers shape M4(b) took
    // out of the daemon's session attach. The two arms below each hold a real
    // endpoint and ask `for_endpoint` about it; the report carries the answer up
    // to `sealed`.
    unsealed(settings, selection, tunnels).await.sealed()
}

/// [`test_endpoint`] before [`EndpointTestReport::sealed`] stamps the derived
/// `ok`. Split so there is exactly one exit to stamp.
async fn unsealed(
    settings: &DesktopSettings,
    selection: &str,
    tunnels: &EndpointTunnels,
) -> EndpointTestReport {
    if selection.eq_ignore_ascii_case(LOCAL_SELECTION_TOKEN) {
        return test_local(tunnels).await;
    }
    if selection.eq_ignore_ascii_case(ALL_SELECTION_TOKEN) {
        return EndpointTestReport::new(
            selection,
            safe_display_text(selection),
            EndpointTestState::UnknownDeck,
            FLEET_IS_NOT_A_DECK.to_string(),
        );
    }
    let Ok(id) = EndpointId::parse(selection) else {
        return EndpointTestReport::new(
            selection,
            safe_display_text(selection),
            EndpointTestState::UnknownDeck,
            message_for(EndpointTestState::UnknownDeck, "", None),
        );
    };
    let row = settings
        .endpoints
        .as_ref()
        .and_then(|endpoints| endpoints.find(&id))
        .cloned();
    let Some(row) = row else {
        return EndpointTestReport::new(
            id.as_str(),
            safe_display_text(id.to_string()),
            EndpointTestState::UnknownDeck,
            message_for(EndpointTestState::UnknownDeck, "", None),
        );
    };
    test_remote(&id, &row, tunnels).await
}

/// What a probe says when the selection is the whole fleet.
///
/// Not in `message_for`, deliberately: that function answers *per state*, and
/// this shares [`EndpointTestState::UnknownDeck`] with the row-is-gone case it
/// is the counterexample to. Giving it a state of its own would be a thirteenth
/// variant, a thirteenth arm in the TypeScript union and a thirteenth row in
/// every table that enumerates them, to distinguish two reports that differ
/// only in one sentence.
const FLEET_IS_NOT_A_DECK: &str =
    "All daemons is every daemon at once, not a daemon to test. Choose one daemon, then test it.";

/// One handshake over a lease.
async fn lease_hello(
    lease: &crate::endpoint_tunnels::TunnelLease,
) -> Result<
    (
        HandshakeInfo,
        dot_agent_deck::daemon_protocol::AttachResponse,
    ),
    crate::daemon_bridge::HelloFailure,
> {
    match lease.client() {
        Ok(client) => hello_or_failure(&client).await,
        Err(text) => Err(crate::daemon_bridge::HelloFailure {
            timed_out: false,
            text,
        }),
    }
}

/// The local deck: no ssh, no tunnel, no forwards — just the handshake.
///
/// It is here rather than left out because "test this deck" should mean the
/// same thing whichever deck is selected, and because it is the one arm of this
/// function a developer can run with nothing configured.
async fn test_local(tunnels: &EndpointTunnels) -> EndpointTestReport {
    let endpoint = crate::local_deck::local_endpoint();
    let deck = safe_display_text(endpoint.describe());
    let mut report = EndpointTestReport::new(
        LOCAL_SELECTION_TOKEN,
        deck.clone(),
        EndpointTestState::DeckNotAnswering,
        String::new(),
    );
    // A local deck has nothing to disclose — no ssh runs, so there are no
    // inherited forwards and no host-key source — and saying so is an answer:
    // `disclosure_known` with empty lists is what the panel renders as "none".
    report.disclosure_known = true;
    match tunnels.acquire(&endpoint).await {
        Ok(lease) => match lease_hello(&lease).await {
            Ok((info, _)) => apply_handshake(&mut report, &info),
            Err(failure) => {
                report.state = EndpointTestState::DeckNotAnswering;
                report.detail = Some(safe_display_text(failure.text));
                report.message = if failure.timed_out {
                    format!(
                        "The daemon at {deck} did not answer within {} seconds. It may be stuck. Restart it on this machine, then test again.",
                        DECK_REPLY_TIMEOUT.as_secs()
                    )
                } else {
                    format!(
                        "No daemon answered at {deck}. Start DOT Deck on this machine, then test again."
                    )
                };
            }
        },
        Err(error) => {
            report.state = EndpointTestState::DeckNotAnswering;
            report.detail = Some(safe_display_text(error.to_string()));
            report.message = format!(
                "No daemon answered at {deck}. Start DOT Deck on this machine, then test again."
            );
        }
    }
    release_if_not_observed(tunnels, &endpoint).await;
    report
}

/// Test a remote deck by the route its row takes (PRD #2829): the app's own
/// tunnel between two Unix machines, `remote test`'s run through `daemon
/// proxy-stdio` when either side is Windows. A tunnel that failed in a way
/// another platform would explain asks the host what it is, as `remote test`
/// does, and a Windows host is then tested as one.
async fn test_remote(
    id: &EndpointId,
    row: &RemoteEndpointSettings,
    tunnels: &EndpointTunnels,
) -> EndpointTestReport {
    use dot_agent_deck::remote_test::{self, Transport, transport_for};
    use dot_agent_deck::remote_tunnel::SshProgram;

    let destination = row.destination();
    let deck = safe_display_text(destination.describe());
    let mut report = EndpointTestReport::new(
        id.as_str(),
        deck.clone(),
        EndpointTestState::TransportFailed,
        String::new(),
    );

    let ssh = match SshProgram::resolve() {
        Ok(ssh) => ssh,
        Err(error) => {
            report.state = EndpointTestState::SshUnavailable;
            report.detail = Some(safe_display_text(error.to_string()));
            report.message = message_for(report.state, &deck, None);
            return report;
        }
    };

    // The disclosure first, and never fatal: it is the cheapest thing here and
    // the one piece of the report that is still worth having when the
    // connection fails.
    //
    // **`ssh -G` opens no network connection, and that is the narrow claim**
    // (PRD #741 final audit **F7**). It is not inert locally: a `Match exec` in
    // the user's own config *runs* under `-G` — measured, the marker file was
    // created — and `PermitLocalCommand=no` does not reach it, because that
    // option governs `LocalCommand`, a different mechanism. `remote_tunnel`'s
    // `PROBE_DEADLINE_SECS` already names `Match exec` as the case its deadline
    // exists for, which is what bounds this.
    //
    // Running it first is still right, and no longer rests on that sentence:
    // every step below — `discover_socket`, then `acquire` — spawns ssh against
    // the same config and runs the same `Match exec`, so the disclosure adds no
    // local execution the button press did not already authorise. It changes
    // the order, not the set.
    let disclosure = resolve_disclosure(&ssh, &destination).await;
    report.disclosure_known = disclosure.known;
    report.forwards = disclosure.forwards;
    report.known_hosts = disclosure.known_hosts;

    let proxied = transport_for(cfg!(windows), row.host_platform()) == Transport::ProxyStdio;
    #[cfg(unix)]
    if !proxied {
        test_tunnelled(&mut report, row, &ssh, tunnels).await;
        let recorded = row.socket.is_some();
        if !remote_test::platform_may_be_wrong(report.state, recorded) {
            return report;
        }
    }
    let _ = tunnels;
    let entry = crate::decks::entry_for_row(row);
    let tested = tokio::task::spawn_blocking(move || {
        if proxied {
            Some(remote_test::test_proxied(&entry, &destination, ssh))
        } else {
            remote_test::test_relearned(&entry, &destination, ssh)
        }
    })
    .await;
    match tested {
        Ok(Some(test)) => apply_shared_test(&mut report, test),
        // The host is what the row says: the tunnel's own failure stands.
        Ok(None) => {}
        Err(error) => {
            report.detail = Some(safe_display_text(format!("the test task failed: {error}")));
            report.message = message_for(report.state, &deck, None);
        }
    }
    report
}

/// Fill `report` from `remote test`'s own run.
fn apply_shared_test(
    report: &mut EndpointTestReport,
    test: dot_agent_deck::remote_test::SharedTest,
) {
    use dot_agent_deck::remote_test::{Speaker, proxied_message, unanswered_message};
    if test.proxied {
        // These connections clear every forward the user's config adds.
        report.forwards = Vec::new();
    }
    report.remedy = test.remedy;
    report.discovered_socket = test.discovered_socket;
    report.platform = test.learned_platform;
    report.windows_binary = test
        .learned_binary
        .map(|binary| binary.as_str().to_string());
    if let Some(reply) = &test.reply {
        report.detail = None;
        apply_handshake(report, &crate::daemon_bridge::classify_reply(reply));
        return;
    }
    report.state = test.state;
    report.detail = test.detail.map(safe_display_text);
    report.message = match test.unanswered {
        Some(waited) => unanswered_message(&report.deck, waited),
        None if test.proxied => proxied_message(test.state, &report.deck, None, Speaker::App),
        None => message_for(test.state, &report.deck, None),
    };
}

/// The tunnelled half of [`test_remote`].
#[cfg(unix)]
async fn test_tunnelled(
    report: &mut EndpointTestReport,
    row: &RemoteEndpointSettings,
    ssh: &dot_agent_deck::remote_tunnel::SshProgram,
    tunnels: &EndpointTunnels,
) {
    let destination = row.destination();
    let deck = report.deck.clone();
    // Issue #2663: what discovery learned is held here and reported for the
    // panel to write back only once a daemon has answered at it (see the end
    // of this function); the early returns below report none.
    let mut discovered = None;
    let stored = row.socket.as_ref().and_then(|socket| socket.socket_path());
    let socket = match stored {
        Some(socket) => socket,
        None => match discover_socket(ssh, &destination).await {
            Ok(socket) => {
                discovered = Some(socket.as_str().to_string());
                socket
            }
            Err(failure) => {
                report.state = failure.state;
                report.remedy = failure.remedy;
                report.detail = failure.detail;
                report.message = message_for(report.state, &deck, None);
                return;
            }
        },
    };

    let endpoint = Endpoint::Remote(row.endpoint_at(socket));
    let lease = match tunnels.acquire(&endpoint).await {
        Ok(lease) => lease,
        Err(error) => {
            // Classified from the TYPED error, which is the whole reason
            // `acquire` hands one over (PRD #741 final audit **F3**). The
            // verdict inside it was derived by `classify_exit` from ssh's RAW
            // stderr; re-deriving it from the flattened string would be
            // matching text `scrub_remote_text` had already rewritten, and
            // stripping can only create matches the raw bytes lacked. The
            // forward cases land on `DeckNotAnswering` through
            // `state_from_tunnel_error`'s own arms rather than through a
            // substring search of `TunnelError`'s prose.
            let (state, remedy) = match &error {
                crate::endpoint_tunnels::AcquireError::Tunnel(tunnel) => {
                    state_from_tunnel_error(tunnel)
                }
                // Nothing about the far host: no ssh here, or a task that died.
                crate::endpoint_tunnels::AcquireError::Local(_) => {
                    (EndpointTestState::TransportFailed, None)
                }
            };
            report.state = state;
            report.remedy = remedy;
            report.detail = Some(safe_display_text(error.to_string()));
            report.message = message_for(state, &deck, None);
            return;
        }
    };

    match lease_hello(&lease).await {
        Ok((info, _)) => apply_handshake(report, &info),
        Err(failure) => {
            report.state = EndpointTestState::DeckNotAnswering;
            report.detail = Some(safe_display_text(failure.text));
            report.message = if failure.timed_out {
                dot_agent_deck::remote_test::unanswered_message(&deck, DECK_REPLY_TIMEOUT)
            } else {
                message_for(report.state, &deck, None)
            };
        }
    }
    report.discovered_socket = socket_to_report(discovered, report.state);

    release_if_not_observed(tunnels, &endpoint).await;
}

/// Issue #2663: the discovered socket the report hands the panel to write
/// back — only when a daemon answered the handshake at it, whatever its
/// verdict. `remote test`'s rule, through the same function, so the CLI and
/// the app record the same paths.
#[cfg(unix)]
fn socket_to_report(discovered: Option<String>, state: EndpointTestState) -> Option<String> {
    dot_agent_deck::remote_test::socket_to_record(discovered, state)
}

/// Give a probe's transport back unless the app is actually using it
/// (`endpoint_tunnels` rule 3, teardown trigger 3).
///
/// A deck the fleet does **not** observe is released, because a tunnel per
/// Test-connection click is exactly the process leak this milestone is about and
/// nothing would otherwise close it until the app exits.
///
/// A deck the fleet **does** observe keeps its transport, and that is the more
/// interesting half. Releasing it would only drop the *map's* handle — a live
/// link still holds a lease, so the child would survive — and the next
/// `establish()` would then open a **second** `ssh` child beside the first for
/// as long as the old link stayed fresh. Testing a deck you are connected to
/// would cost a duplicate authenticated session, which is the same defect this
/// function exists to avoid, arrived at from the other side.
///
/// # The predicate is "observed", not "selected" (PRD #742 M3)
///
/// It compared against `selected_endpoint()` until M3, and carried the name
/// `release_if_not_selected` until M6 — one milestone longer, because the test
/// below was written by a role whose brief forbade editing it. The two agreed
/// for every selection but
/// [`crate::settings::Selection::All`], under which the resolved deck is the
/// **local** one — so **Test connection** on any remote deck in a fleet read as
/// "not the selection" and released the transport of a deck the app was actively
/// watching. Inert while nothing held a lease on a non-selected deck, and a
/// duplicate `ssh` child the moment M3's per-deck watchers do: the watcher keeps
/// the child alive through its own lease while the next `establish()` opens a
/// second one beside it. The converse still has to hold, and the same test pins
/// it — a fix that simply stopped releasing would trade one leak for another.
///
/// Sourced from the **applied** observed set (`crate::dto::deck_is_observed`)
/// rather than from the settings document this command was handed, which is
/// optimistic: the panel saves as the user types, so the document can name a
/// deck no watcher has been started for yet. What must not be released is a deck
/// something is *currently* holding, and that is what the applied set describes.
///
/// Compared by [`dot_agent_deck::daemon_client::EndpointIdentity`], not by
/// `describe()`, and this is the sharp direction of PRD #741's Greptile P1: a
/// display string omits the remote socket path, the identity file and the jump
/// host, so a probe of a deck differing from an observed one only in one of
/// those read as "this one IS observed" and **kept** its transport. Nothing else
/// closes one, so every such click leaked an authenticated `ssh` child — the
/// exact leak this function exists to prevent, reached by mistaking two decks
/// for one.
///
/// Also reached from `daemon_bridge::reconnect_and_snapshot`, for a deck that
/// left the fleet while its Reconnect's handshake was out (issue #1994).
pub(crate) async fn release_if_not_observed(tunnels: &EndpointTunnels, endpoint: &Endpoint) {
    if !crate::dto::deck_is_observed(endpoint) {
        tunnels.release(endpoint).await;
    }
}

/// Why discovery could not produce a socket path: the main crate's, with
/// its detail scrubbed again for this panel.
#[cfg(unix)]
use dot_agent_deck::remote_test::DiscoveryFailure;

/// Ask the far host where its deck listens: the main crate's
/// [`dot_agent_deck::remote_test::discover_socket`], shared with `remote
/// test` (issue #2663), on a blocking worker.
///
/// One ssh exec, bounded in time and in captured bytes by `run_probe`. A
/// non-zero exit or unparsable output is *not* folded into a generic failure:
/// ssh's own stderr is classified exactly as the tunnel's is, so a host-key
/// problem discovered here reads the same as one discovered a step later.
#[cfg(unix)]
async fn discover_socket(
    ssh: &dot_agent_deck::remote_tunnel::SshProgram,
    destination: &dot_agent_deck::remote_tunnel::SshDestination,
) -> Result<dot_agent_deck::remote_tunnel::RemoteSocketPath, DiscoveryFailure> {
    let probe_ssh = ssh.clone();
    let probe_destination = destination.clone();
    let probe = tokio::task::spawn_blocking(move || {
        dot_agent_deck::remote_test::discover_socket(&probe_ssh, &probe_destination)
    })
    .await;
    match probe {
        Ok(Ok(socket)) => Ok(socket),
        Ok(Err(failure)) => Err(DiscoveryFailure {
            detail: failure.detail.map(safe_display_text),
            ..failure
        }),
        Err(error) => Err(DiscoveryFailure {
            state: EndpointTestState::TransportFailed,
            remedy: None,
            detail: Some(safe_display_text(format!(
                "the discovery probe task failed: {error}"
            ))),
        }),
    }
}

/// What one `ssh -G` run disclosed about the resolved configuration.
///
/// `known` is `false` whenever the resolution did not run or could not be read,
/// and that is **not** the same claim as "there are none" — a disclosure that
/// quietly says "no forwards" when it could not look is worse than one that
/// says it does not know. Both lists are gated by it because both come from the
/// one run.
#[derive(Default)]
struct ConfigDisclosure {
    known: bool,
    forwards: Vec<String>,
    known_hosts: Vec<String>,
}

/// Resolve what the tunnel will inherit from the user's ssh config: the
/// forwards it will carry, and the host keys it will be checked against.
///
/// **Nothing ssh printed is dropped on the way here** (PRD #741 final audit
/// **F1**). `parse_ssh_g` keeps a forward line whose value it cannot split as a
/// `ResolvedForward::Unsplit` rather than skipping it, so a `LocalForward`
/// whose path contains a space — a macOS home directory is enough, no adversary
/// needed — reaches this list instead of vanishing into a `(true, [])` that the
/// panel would have rendered as silence.
async fn resolve_disclosure(
    ssh: &dot_agent_deck::remote_tunnel::SshProgram,
    destination: &dot_agent_deck::remote_tunnel::SshDestination,
) -> ConfigDisclosure {
    use dot_agent_deck::remote_doctor::parse_ssh_g;

    let probe_ssh = ssh.clone();
    let probe_destination = destination.clone();
    let probe = tokio::task::spawn_blocking(move || ssh_g(&probe_ssh, &probe_destination)).await;
    let Ok(Some(dump)) = probe else {
        return ConfigDisclosure::default();
    };
    let resolved = parse_ssh_g(&dump);
    ConfigDisclosure {
        known: true,
        forwards: resolved
            .forwards
            .iter()
            .map(|forward| safe_display_text(forward.to_string()))
            .collect(),
        known_hosts: resolved
            .known_hosts_lines()
            .into_iter()
            .map(safe_display_text)
            .collect(),
    }
}

/// What `ssh -G` resolves for `destination`, or `None` when it could not be
/// read. Blocking.
#[cfg(unix)]
fn ssh_g(
    ssh: &dot_agent_deck::remote_tunnel::SshProgram,
    destination: &dot_agent_deck::remote_tunnel::SshDestination,
) -> Option<String> {
    use dot_agent_deck::remote_tunnel::{ProbeConfig, resolved_config_args, run_probe};
    let config = ProbeConfig::create().ok()?;
    let output = run_probe(ssh, &resolved_config_args(destination, config.path())).ok()?;
    (output.status == Some(0) && !output.truncated).then_some(output.stdout)
}

/// [`ssh_g`] where no ssh config is generated: the resolution the jump-host
/// check reads.
#[cfg(not(unix))]
fn ssh_g(
    ssh: &dot_agent_deck::remote_tunnel::SshProgram,
    destination: &dot_agent_deck::remote_tunnel::SshDestination,
) -> Option<String> {
    dot_agent_deck::remote_test::proxy_jump_dump(ssh.path(), destination, "exit").ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dot_agent_deck::daemon_protocol::{AttachResponse, RunningAgentsSummary};

    /// The handshake states, driven through `daemon_bridge`'s own classifier so
    /// this cannot disagree with the connection banner about the same daemon.
    fn info(response: &AttachResponse, client_build: &str) -> HandshakeInfo {
        crate::daemon_bridge::classify_handshake_for_test(response, client_build)
    }

    /// PRD #2829: `remote test`'s own run fills the app's report in the app's
    /// words. A Windows deck too old for the app names the upgrade command, and
    /// what the run learned about the host is handed to the panel.
    #[test]
    fn a_shared_test_fills_the_report_in_the_apps_words() {
        use dot_agent_deck::remote_test::SharedTest;
        let test = SharedTest {
            state: EndpointTestState::TransportFailed,
            proxied: true,
            discovered_socket: None,
            remedy: Some("dot-agent-deck remote upgrade win".to_string()),
            detail: Some("the deck there is too old".to_string()),
            unanswered: None,
            reply: None,
            learned_platform: Some("windows-amd64"),
            learned_binary: None,
        };
        let blank = || {
            let mut report = EndpointTestReport::new(
                "deck1",
                "dev@win".to_string(),
                EndpointTestState::TransportFailed,
                String::new(),
            );
            report.forwards = vec!["LocalForward 1 2".to_string()];
            report
        };
        let mut report = blank();
        apply_shared_test(&mut report, test.clone());
        assert_eq!(report.state, EndpointTestState::TransportFailed);
        assert!(report.message.contains("dev@win"), "{}", report.message);
        assert_eq!(
            report.remedy.as_deref(),
            Some("dot-agent-deck remote upgrade win")
        );
        assert_eq!(report.platform, Some("windows-amd64"));
        assert!(
            report.forwards.is_empty(),
            "this connection carries no forwards"
        );

        let mut reply = AttachResponse::hello(PROTOCOL_VERSION);
        reply.build_version = Some(dot_agent_deck::build_id::local_build_id());
        let mut report = blank();
        apply_shared_test(
            &mut report,
            SharedTest {
                state: EndpointTestState::Reachable,
                remedy: None,
                reply: Some(reply),
                ..test
            },
        );
        assert_eq!(
            report.state,
            EndpointTestState::Reachable,
            "{}",
            report.message
        );
        assert_eq!(report.server_protocol_version, Some(PROTOCOL_VERSION));
    }

    /// A deck that agrees with this build about the contract, stamped however
    /// the caller likes.
    ///
    /// The stamp is a parameter because several cases below are *about* the
    /// stamp — that it is reported, that it is scrubbed — and none of them is
    /// about it deciding anything, which since issue #801 it does not.
    fn hello_with_build(build: Option<&str>) -> AttachResponse {
        let mut reply = AttachResponse::hello(PROTOCOL_VERSION)
            .with_running_agents(RunningAgentsSummary::default());
        reply.build_version = build.map(str::to_string);
        reply
    }

    /// A deck one declared contract break away from this build, stamped however
    /// the caller likes — the reply that reaches the contract branch.
    fn hello_one_break_behind(build: Option<&str>) -> AttachResponse {
        let mut reply = crate::daemon_bridge::hello_from_a_deck_one_declared_break_behind()
            .with_running_agents(RunningAgentsSummary::default());
        reply.build_version = build.map(str::to_string);
        reply
    }

    /// Issue #2663: `dot-agent-deck remote test` classifies a `Hello` with the
    /// main crate's `state_from_hello`, and this panel through
    /// `daemon_bridge`'s classifier. Over the same replies the two must name
    /// the same state, or the CLI and the app would disagree about one daemon.
    /// Scenario: Both clients receive the same successful and refused Hello
    /// replies, including a busy refusal with an absent or different version.
    /// They report the same verdict, with every refused Hello HandshakeRefused.
    #[test]
    fn state_from_hello_agrees_with_classify_handshake() {
        let build = dot_agent_deck::build_id::local_build_id();
        let mut refused = hello_with_build(Some(&build));
        refused.ok = false;
        refused.error = Some("busy".into());
        let mut other_protocol = hello_with_build(Some(&build));
        other_protocol.server_version = Some(PROTOCOL_VERSION + 1);
        let mut no_protocol = hello_with_build(Some(&build));
        no_protocol.server_version = None;
        let mut undeclared = hello_with_build(Some(&build));
        undeclared.contract_breaks = None;
        let cases = [
            hello_with_build(Some(&build)),
            hello_with_build(Some("0.1.0-gdeadbee")),
            hello_one_break_behind(Some(&build)),
            refused,
            other_protocol,
            no_protocol,
            undeclared,
        ];
        let mut seen = std::collections::BTreeSet::new();
        for response in &cases {
            let app = state_from_handshake(&info(response, &build));
            assert_eq!(
                dot_agent_deck::remote_test::state_from_hello(response),
                app,
                "the CLI and the app disagree about {response:?}"
            );
            seen.insert(format!("{app:?}"));
        }
        assert_eq!(
            seen.len(),
            4,
            "the fixtures must reach all four handshake states: {seen:?}"
        );

        let refused_without_version = AttachResponse::err("busy");
        let mut refused_other_version = AttachResponse::err("busy");
        refused_other_version.server_version = Some(PROTOCOL_VERSION + 1);
        let refused = [refused_without_version, refused_other_version];
        let cli = refused
            .iter()
            .map(dot_agent_deck::remote_test::state_from_hello)
            .collect::<Vec<_>>();
        let app = refused
            .iter()
            .map(|response| state_from_handshake(&info(response, &build)))
            .collect::<Vec<_>>();
        assert_eq!(cli, vec![EndpointTestState::HandshakeRefused; 2]);
        assert_eq!(
            app, cli,
            "both clients must report HandshakeRefused for a busy Hello, whether its version is absent or different"
        );
    }

    /// PRD #741 final audit **F4**: the handshake sentence and the daemon's own
    /// build stamp are the two fields that carry the REMOTE daemon's
    /// unvalidated `build_version`, and `safe_message` (category `Cc`) lets the
    /// bidi controls straight through. A right-to-left override in a stamp
    /// reverses everything the banner prints after it.
    #[test]
    fn a_handshake_scrubs_the_remote_stamp_of_bidi_as_well_as_control() {
        let hostile = "0.38.0-g5a56361\u{202e}drowssap";
        let response = hello_one_break_behind(Some(hostile));
        let classified = info(&response, "0.39.0-gabc1234");
        let mut report = EndpointTestReport::new(
            "deck1",
            "deploy@build-box".into(),
            EndpointTestState::TransportFailed,
            String::new(),
        );

        apply_handshake(&mut report, &classified);

        assert_eq!(report.state, EndpointTestState::ContractDiffers);
        assert!(
            !report.message.contains('\u{202e}'),
            "the sentence still carries the override: {:?}",
            report.message
        );
        assert!(
            !report
                .daemon_build_version
                .as_deref()
                .unwrap_or_default()
                .contains('\u{202e}'),
            "the stamp still carries the override: {:?}",
            report.daemon_build_version
        );
        assert!(
            !report
                .detail
                .as_deref()
                .unwrap_or_default()
                .contains('\u{202e}'),
            "the details still carry the override: {:?}",
            report.detail
        );
        assert!(
            report.daemon_build_version.as_deref() == Some("0.38.0-g5a56361drowssap"),
            "scrubbing must strip the control and keep the rest: {:?}",
            report.daemon_build_version
        );
    }

    /// A matching build and a matching wire is the one state that reads as ok.
    #[test]
    fn a_matching_deck_is_reachable() {
        let response = hello_with_build(Some("0.39.0-gabc1234"));
        let state = state_from_handshake(&info(&response, "0.39.0-gabc1234"));
        assert_eq!(state, EndpointTestState::Reachable);
        assert!(state.is_ok());
    }

    /// A declared contract break is its own state, distinct from a protocol
    /// refusal — the user can override one and not the other.
    #[test]
    fn a_contract_difference_is_its_own_state() {
        let response = hello_one_break_behind(Some("0.39.0-gdead111"));
        let state = state_from_handshake(&info(&response, "0.39.0-gabc1234"));
        assert_eq!(state, EndpointTestState::ContractDiffers);
        assert!(
            !state.is_ok(),
            "a declared break must not read as a clean pass: the override is a judgement the \
             user makes on the connection screen"
        );
    }

    /// Issue #801, the measured false positive at this seam: two builds that
    /// agree about the contract are `Reachable` however far apart their stamps
    /// are — including across the minor boundary that used to refuse them.
    ///
    /// `0.38.0` against `0.39.0` is the pair from the issue, whose
    /// `git diff v0.39.0 HEAD -- src/` was empty.
    #[test]
    fn stamps_a_release_apart_are_reachable_when_the_contract_agrees() {
        let response = hello_with_build(Some("0.39.0-g1ea0fe7"));
        let state = state_from_handshake(&info(&response, "0.38.0-gfa02054-dirty"));
        assert_eq!(state, EndpointTestState::Reachable);
        assert!(state.is_ok());
    }

    /// The wire disagreeing is the state no override reaches. The report
    /// carries both numbers, and they are shown under the result's details —
    /// the sentence itself says which side is older in plain words, because a
    /// user cannot act on a protocol number (CLAUDE.md rule 21).
    #[test]
    fn a_protocol_difference_is_named_and_carries_both_versions() {
        let mut response = hello_with_build(Some("0.39.0-gabc1234"));
        response.server_version = Some(PROTOCOL_VERSION + 1);
        let classified = info(&response, "0.39.0-gabc1234");
        assert_eq!(
            state_from_handshake(&classified),
            EndpointTestState::ProtocolRefused
        );

        let mut report = EndpointTestReport::new(
            "deck1",
            "deploy@build-box".into(),
            EndpointTestState::TransportFailed,
            String::new(),
        );
        apply_handshake(&mut report, &classified);
        assert_eq!(report.state, EndpointTestState::ProtocolRefused);
        assert_eq!(report.client_protocol_version, PROTOCOL_VERSION);
        assert_eq!(report.server_protocol_version, Some(PROTOCOL_VERSION + 1));
        assert!(
            report.message.contains("This app is older than the daemon"),
            "the sentence names the older side: {}",
            report.message
        );
        assert!(
            !report.message.chars().any(|c| c.is_ascii_digit()),
            "no protocol number in the sentence: {}",
            report.message
        );
        let detail = report.detail.expect("the numbers move to the details");
        assert!(
            detail.contains(&PROTOCOL_VERSION.to_string())
                && detail.contains(&(PROTOCOL_VERSION + 1).to_string()),
            "the details name both versions: {detail}"
        );
    }

    /// The verdict a report seals with follows its handshake, and no longer
    /// follows the deck's kind (issue #801).
    ///
    /// PRD #741 M8 had one state read two ways by kind, because a *stamp*
    /// difference against a remote deck was noise. The stamp no longer
    /// classifies anything, so the state that survives is a declared contract
    /// break — which is not noise for a deck of either kind, and which the
    /// banner refuses for either kind. The two screens still agree; they now
    /// agree on one answer instead of two.
    #[test]
    fn a_report_seals_from_its_handshake_whatever_the_deck_kind() {
        let classified = crate::daemon_bridge::classify_handshake_for_test(
            &hello_one_break_behind(Some("0.39.0-gfeedface")),
            "0.39.0-gabc1234",
        );
        let mut report = EndpointTestReport::new(
            "deck1",
            "deploy@build-box".into(),
            EndpointTestState::TransportFailed,
            String::new(),
        );
        apply_handshake(&mut report, &classified);
        let sealed = report.sealed();

        assert_eq!(sealed.state, EndpointTestState::ContractDiffers);
        assert!(
            !sealed.ok,
            "a declared break is not a clean pass — the override is a judgement the user makes \
             on the connection screen"
        );
    }

    /// A daemon that rejects `Hello` outright is not a version problem and does
    /// not read as one.
    #[test]
    fn a_rejected_hello_is_a_handshake_refusal() {
        let mut response = hello_with_build(Some("0.39.0-gabc1234"));
        response.ok = false;
        response.error = Some("attach is disabled".into());
        assert_eq!(
            state_from_handshake(&info(&response, "0.39.0-gabc1234")),
            EndpointTestState::HandshakeRefused
        );
    }

    /// A selection naming a row this document does not hold is reported as
    /// itself — not as "connected to local", and not as a transport failure.
    #[tokio::test]
    async fn a_selection_naming_a_missing_row_reports_unknown_deck() {
        let settings = DesktopSettings::default();
        let tunnels = EndpointTunnels::default();
        let report = test_endpoint(&settings, "0123456789abcdef", &tunnels).await;
        assert_eq!(report.state, EndpointTestState::UnknownDeck);
        assert_eq!(report.endpoint_id, "0123456789abcdef");
        assert!(!report.state.is_ok());
    }

    /// A malformed token is the same answer. It is reachable from a hand-edited
    /// document, which is the only writer that can produce one.
    #[tokio::test]
    async fn a_malformed_selection_token_reports_unknown_deck() {
        let settings = DesktopSettings::default();
        let tunnels = EndpointTunnels::default();
        let report = test_endpoint(&settings, "not a valid id", &tunnels).await;
        assert_eq!(report.state, EndpointTestState::UnknownDeck);
    }

    /// The fleet token is not a missing row, and PRD #742 M6 stops it being
    /// reported as one.
    ///
    /// `EndpointId::parse` refuses the reserved word `all`, so before M6 this
    /// landed on the malformed-token arm above and came back "That deck is no
    /// longer in this settings document" — untrue twice over: All Decks is not
    /// a deck, and it has not gone anywhere. The state is unchanged, because no
    /// probe was made and the report carries no deck; the sentence is what had
    /// to move, and it says what to do instead.
    #[tokio::test]
    async fn the_fleet_token_is_told_it_is_not_a_deck_rather_than_a_missing_row() {
        let settings = DesktopSettings::default();
        let tunnels = EndpointTunnels::default();
        let report = test_endpoint(&settings, ALL_SELECTION_TOKEN, &tunnels).await;

        assert_eq!(report.state, EndpointTestState::UnknownDeck);
        assert!(!report.state.is_ok());
        assert_eq!(report.message, FLEET_IS_NOT_A_DECK);
        assert_ne!(
            report.message,
            message_for(EndpointTestState::UnknownDeck, "", None),
            "the fleet must not be told a deck it never named has been removed"
        );

        // Case-insensitively, the way every other reserved token is read.
        let upper = test_endpoint(&settings, "ALL", &tunnels).await;
        assert_eq!(upper.message, FLEET_IS_NOT_A_DECK);
    }

    /// Every text field a remote or a planted ssh config can influence is
    /// stripped of bidi characters, not only of control characters.
    #[test]
    fn report_text_is_bidi_safe() {
        let report = EndpointTestReport::new(
            "deck1",
            safe_display_text("build\u{202e}box"),
            EndpointTestState::TransportFailed,
            String::new(),
        );
        assert_eq!(report.deck, "buildbox");
    }

    // -----------------------------------------------------------------------
    // Against a real socket
    //
    // The tier that can actually exercise a connection (see
    // `docs/develop/desktop-gui-remote-decks.md`): a scripted daemon on a Unix socket, the
    // real `Hello` frame, and the real classifier. The browser tiers cannot see
    // any of this, which is why the properties that matter live here and run in
    // the required `build` job.
    // -----------------------------------------------------------------------

    /// A private directory plus a socket path inside it, short enough for
    /// `sun_path`.
    #[cfg(unix)]
    fn scratch_socket(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "dad-m10-{tag}-{}-{:x}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.subsec_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let socket = dir.join("attach.sock");
        (dir, socket)
    }

    /// Bind at a mode the local trust check accepts — `establish()` runs
    /// `verify_endpoint_trusted` on the inode before it connects, so a socket
    /// left at the ambient umask would be refused before any handshake.
    #[cfg(unix)]
    fn bind_trusted(socket: &std::path::Path) -> tokio::net::UnixListener {
        use std::os::unix::fs::PermissionsExt;
        let listener = tokio::net::UnixListener::bind(socket).expect("bind the scripted daemon");
        std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))
            .expect("restate 0o600 on the socket inode");
        listener
    }

    /// A scripted daemon that answers `replies.len()` connections, one request
    /// each. One request per connection is not a simplification: the real
    /// daemon's `handle_connection` reads exactly ONE frame and returns.
    #[cfg(unix)]
    async fn scripted_daemon(listener: tokio::net::UnixListener, replies: Vec<AttachResponse>) {
        use dot_agent_deck::daemon_protocol::{KIND_REQ, KIND_RESP, read_frame, write_frame};
        for reply in replies {
            let (stream, _peer) = listener.accept().await.expect("accept one client");
            let (mut reader, mut writer) = stream.into_split();
            let (kind, _payload) = read_frame(&mut reader)
                .await
                .expect("read the request frame")
                .expect("the client sent a frame");
            assert_eq!(kind, KIND_REQ);
            let encoded = serde_json::to_vec(&reply).expect("serialize the reply");
            write_frame(&mut writer, KIND_RESP, &encoded)
                .await
                .expect("answer the client");
        }
    }

    /// Point this test's local deck at `socket`, probe it, and hand back the
    /// report.
    ///
    /// Through [`crate::local_deck`]'s per-thread seam rather than
    /// `DOT_AGENT_DECK_ATTACH_SOCKET`: the variable is process-global, so under a
    /// plain `cargo test` every sibling test resolving the local deck while it
    /// was moved saw this scratch socket instead (issue #1078).
    #[cfg(unix)]
    async fn against_local_socket(socket: &std::path::Path) -> EndpointTestReport {
        let _local_deck = crate::local_deck::test_override::point_local_deck_at(socket);
        let tunnels = EndpointTunnels::default();
        test_endpoint(&DesktopSettings::default(), "local", &tunnels).await
    }

    /// A deck that answers with this build's own stamp: the one green state.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_deck_that_answers_compatibly_is_reachable() {
        let (dir, socket) = scratch_socket("reachable");
        let listener = bind_trusted(&socket);
        let mut reply = hello_with_build(Some(&dot_agent_deck::build_id::local_build_id()));
        reply.running_agents = Some(RunningAgentsSummary::default());
        let daemon = tokio::spawn(scripted_daemon(listener, vec![reply]));

        let report = against_local_socket(&socket).await;
        daemon.await.expect("the scripted daemon must not panic");

        assert_eq!(report.state, EndpointTestState::Reachable);
        assert!(report.ok);
        assert_eq!(report.server_protocol_version, Some(PROTOCOL_VERSION));
        assert!(
            report.disclosure_known && report.forwards.is_empty(),
            "a local deck inherits no ssh forwards, and saying so is an answer rather than an              absence"
        );
        assert!(
            report.known_hosts.is_empty(),
            "a local deck runs no ssh, so it has no resolved host-key source to name"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A wire disagreement over a real socket, named and carrying both numbers.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_wire_disagreement_over_a_real_socket_names_the_versions() {
        let (dir, socket) = scratch_socket("protocol");
        let listener = bind_trusted(&socket);
        let mut reply = hello_with_build(Some(&dot_agent_deck::build_id::local_build_id()));
        reply.server_version = Some(PROTOCOL_VERSION + 1);
        let daemon = tokio::spawn(scripted_daemon(listener, vec![reply]));

        let report = against_local_socket(&socket).await;
        daemon.await.expect("no panic");

        assert_eq!(report.state, EndpointTestState::ProtocolRefused);
        assert!(!report.ok);
        assert_eq!(report.client_protocol_version, PROTOCOL_VERSION);
        assert_eq!(report.server_protocol_version, Some(PROTOCOL_VERSION + 1));
        assert!(
            report
                .detail
                .as_deref()
                .unwrap_or_default()
                .contains(&(PROTOCOL_VERSION + 1).to_string()),
            "the details must name what the daemon reported: {:?}",
            report.detail
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A declared contract break over a real socket is a different state from a
    /// wire disagreement, which is the distinction the panel needs in order to
    /// say anything useful.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_contract_break_over_a_real_socket_is_not_a_wire_disagreement() {
        let (dir, socket) = scratch_socket("contract");
        let listener = bind_trusted(&socket);
        // Derived from this build's own declared breaks rather than written out:
        // the client half of the comparison is whatever this build compiled in.
        // See `daemon_bridge::hello_from_a_deck_one_declared_break_behind`.
        let daemon_stamp = "0.39.0-gfeedface";
        let daemon = tokio::spawn(scripted_daemon(
            listener,
            vec![hello_one_break_behind(Some(daemon_stamp))],
        ));

        let report = against_local_socket(&socket).await;
        daemon.await.expect("no panic");

        assert_eq!(report.state, EndpointTestState::ContractDiffers);
        assert!(
            !report.ok,
            "the verdict must survive the whole probe: `test_endpoint` does not decide it, so \
             this is the end-to-end check that the handshake's answer reaches `sealed`"
        );
        assert_eq!(report.daemon_build_version.as_deref(), Some(daemon_stamp));
        assert_eq!(report.server_protocol_version, Some(PROTOCOL_VERSION));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Nothing listening is its own state, and it is the one a user meets most
    /// often. It must not read as a version problem.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_deck_that_is_not_listening_is_reported_as_not_answering() {
        let (dir, socket) = scratch_socket("silent");
        // Deliberately never bound: the path does not exist at all.
        let report = against_local_socket(&socket).await;

        assert_eq!(report.state, EndpointTestState::DeckNotAnswering);
        assert!(!report.ok);
        assert!(report.server_protocol_version.is_none());
        assert!(
            report.detail.is_some(),
            "the reason the connection failed belongs in the report"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Scenario: a daemon takes the connection and never answers. The report
    /// says it did not answer in time and may be stuck, not that none is
    /// there to start.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_deck_that_never_answers_is_reported_as_stuck_rather_than_absent() {
        let (dir, socket) = scratch_socket("stuck");
        let listener = bind_trusted(&socket);
        let (report, _held) = tokio::join!(against_local_socket(&socket), async {
            let accepted = listener.accept().await.expect("accept the client");
            // With nothing else to run, the paused clock jumps to the wait's
            // own deadline.
            tokio::time::pause();
            accepted
        });

        assert_eq!(report.state, EndpointTestState::DeckNotAnswering);
        assert!(
            report.message.contains("did not answer within 15 seconds")
                && !report.message.contains("No daemon answered"),
            "{}",
            report.message
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Both halves of teardown trigger 3, on one scripted socket.
    ///
    /// Testing a deck that is **not** the selection must leave nothing held —
    /// that is the process leak the ownership rules exist to close. Testing the
    /// deck the app is actually using must keep its transport, because
    /// releasing it would only drop the map's handle and the next `establish()`
    /// would then open a second `ssh` child beside the one a live link still
    /// holds.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_probe_releases_a_deck_it_is_not_connected_to_and_keeps_the_one_it_is() {
        let (dir, socket) = scratch_socket("release");
        let listener = bind_trusted(&socket);
        let matching = || hello_with_build(Some(&dot_agent_deck::build_id::local_build_id()));
        let daemon = tokio::spawn(scripted_daemon(listener, vec![matching(), matching()]));

        // The applied selection is a process-global (issue #1078), so the writes
        // below are under its lock. The local deck is moved through the
        // per-thread seam, which needs none.
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        let local_deck = crate::local_deck::test_override::point_local_deck_at(&socket);

        // A document whose selection resolves to a REMOTE deck, so the local
        // deck this test probes is genuinely not the one in use.
        let elsewhere = document_selecting_a_remote_deck();
        crate::dto::apply_settings_selection(&elsewhere);
        let tunnels = EndpointTunnels::default();
        let unselected = test_endpoint(&elsewhere, "local", &tunnels).await;
        let held_after_unselected = tunnels.held().await;

        // Now the local deck IS the selection.
        crate::dto::apply_settings_selection(&DesktopSettings::default());
        let selected = test_endpoint(&DesktopSettings::default(), "local", &tunnels).await;
        let held_after_selected = tunnels.held().await;

        drop(local_deck);
        daemon.await.expect("no panic");

        assert_eq!(unselected.state, EndpointTestState::Reachable);
        assert_eq!(
            held_after_unselected, 0,
            "a deck that is not the selection must not keep a transport: one tunnel per \
             Test-connection click is the process leak this milestone is about"
        );
        assert_eq!(selected.state, EndpointTestState::Reachable);
        assert_eq!(
            held_after_selected, 1,
            "the deck the app is connected to keeps its transport, or the next establishment \
             opens a second ssh child beside the one a live link still holds"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A document whose `[endpoints]` selection names a connectable remote row.
    #[cfg(unix)]
    fn document_selecting_a_remote_deck() -> DesktopSettings {
        use crate::settings::{EndpointSettings, Selection};
        use dot_agent_deck::remote_tunnel::{Hostname, RemoteAttachAddress};

        let id = EndpointId::parse("deck0000000000aa").expect("a valid id");
        let mut row = RemoteEndpointSettings::new(
            id.clone(),
            Hostname::parse("build-box").expect("a valid host"),
        );
        row.socket = Some(
            RemoteAttachAddress::parse("/run/user/1000/dot-agent-deck-attach.sock").expect("path"),
        );
        DesktopSettings {
            endpoints: Some(EndpointSettings {
                remote: vec![row],
                selection: Selection::One(id),
            }),
            ..DesktopSettings::default()
        }
    }

    // -----------------------------------------------------------------------
    // PRD #742 M3 — the regression guard for a defect M3 CREATES
    //
    // `release_if_not_observed` compared the probed deck against
    // `crate::dto::selected_endpoint()` before M3, which is what it was called
    // `release_if_not_selected` for. Under `Selection::All` the selected deck
    // resolves to the LOCAL one, so **Test connection** on any remote observed
    // deck released that deck's transport.
    //
    // That is inert today — nothing holds a lease on a non-selected deck, so the
    // release drops the only handle and the next use re-opens. It becomes a real
    // defect the moment M3's per-deck watchers hold leases: releasing the map's
    // handle leaves the child alive under the watcher while the next
    // `establish()` opens a SECOND `ssh` child beside it. A duplicate
    // authenticated session is the exact hazard this function's own doc comment
    // warns about, arrived at from the fleet's side.
    // -----------------------------------------------------------------------

    /// A one-row fleet document under `Selection::All`, plus the connectable
    /// endpoint for that row.
    #[cfg(unix)]
    fn fleet_with(host: &str) -> (DesktopSettings, Endpoint) {
        use crate::settings::{EndpointSettings, Selection};
        use dot_agent_deck::remote_tunnel::{Hostname, RemoteAttachAddress};

        let mut row = RemoteEndpointSettings::new(
            EndpointId::parse("deck000000000042").expect("a valid id"),
            Hostname::parse(host).expect("a valid host"),
        );
        row.socket = Some(RemoteAttachAddress::parse("/run/deck.sock").expect("a path"));
        let settings = DesktopSettings {
            endpoints: Some(EndpointSettings {
                remote: vec![row],
                selection: Selection::All,
            }),
            ..DesktopSettings::default()
        };
        let endpoint = settings
            .connectable_endpoints()
            .into_iter()
            .find(|endpoint| matches!(endpoint, Endpoint::Remote(_)))
            .expect("the fleet observes its remote row");
        (settings, endpoint)
    }

    /// Scenario: the fleet is selected, a remote deck in it holds a transport,
    /// and **Test connection** is run against that deck. The probe must leave
    /// that deck's transport in place; a deck the fleet does NOT observe must
    /// still have its transport given back.
    ///
    /// The correct predicate is "is this deck **observed**", sourced from the
    /// APPLIED observed set rather than from the optimistic document the webview
    /// passes in — `crate::dto::apply_settings_selection` is the one writer of
    /// applied selection state, so the set belongs beside the deck it already
    /// stores. This test does not care where it is stored; it drives the
    /// behaviour through the applied document.
    ///
    /// The second half is not decoration: `release_if_not_observed` exists to
    /// stop a tunnel leaking per Test-connection click, and a fix that simply
    /// stopped releasing would trade one leak for another.
    #[cfg(unix)]
    #[tokio::test]
    async fn testing_an_observed_deck_keeps_its_transport() {
        let (fleet, observed) = fleet_with("build-box.example.com");
        let (_unobserved_doc, stranger) = fleet_with("not-in-the-fleet.example.com");
        // The applied selection is a process-global (issue #1078): held for the
        // whole test, because `release_if_not_observed` reads the observed set
        // this writes and a sibling's write landing between the two would decide
        // the assertion.
        let _selection = crate::dto::SELECTION_LOCK.lock().await;
        crate::dto::apply_settings_selection(&fleet);

        let tunnels = EndpointTunnels::default();
        tunnels.insert_stand_in(&observed).await;
        assert_eq!(tunnels.held().await, 1, "the fixture must seed a transport");

        release_if_not_observed(&tunnels, &observed).await;
        assert_eq!(
            tunnels.held().await,
            1,
            "probing a deck the fleet OBSERVES must not release its transport — \
             a watcher is holding a lease on it, so the next establish() would \
             open a second ssh child beside the live one"
        );

        // The converse still holds: a deck nothing observes is still released.
        tunnels.insert_stand_in(&stranger).await;
        assert_eq!(tunnels.held().await, 2);
        release_if_not_observed(&tunnels, &stranger).await;
        assert_eq!(
            tunnels.held().await,
            1,
            "a deck outside the observed set must still give its transport back \
             — that leak is what this function exists for"
        );

        crate::dto::apply_settings_selection(&DesktopSettings::default());
    }

    /// Issue #2663: Test connection hands a discovered socket back for the
    /// panel to save only when a daemon answered the handshake at it —
    /// whatever its verdict, classified here by the app's own handshake
    /// classifier — and never when nothing answered there.
    #[cfg(unix)]
    #[test]
    fn a_discovered_socket_is_reported_only_after_a_daemon_answered() {
        let discovered = || Some("/run/user/1000/dot-agent-deck/attach.sock".to_string());
        let mut refused = hello_with_build(None);
        refused.ok = false;
        refused.error = Some("busy".to_string());
        let mut other_protocol = hello_with_build(None);
        other_protocol.server_version = Some(PROTOCOL_VERSION + 1);
        for (reply, expected) in [
            (hello_with_build(None), EndpointTestState::Reachable),
            (other_protocol, EndpointTestState::ProtocolRefused),
            (refused, EndpointTestState::HandshakeRefused),
        ] {
            let state = state_from_handshake(&info(&reply, "local-build"));
            assert_eq!(state, expected);
            assert_eq!(
                socket_to_report(discovered(), state),
                discovered(),
                "{state:?}"
            );
        }
        assert_eq!(
            socket_to_report(discovered(), EndpointTestState::ContractDiffers),
            discovered()
        );
        for state in [
            EndpointTestState::DeckNotAnswering,
            EndpointTestState::TransportFailed,
            EndpointTestState::HostUnreachable,
            EndpointTestState::AuthFailed,
        ] {
            assert_eq!(socket_to_report(discovered(), state), None, "{state:?}");
        }
    }
}
