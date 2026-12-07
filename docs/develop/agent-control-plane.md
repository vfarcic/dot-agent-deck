# What an agent can reach: the deck's control plane per agent (PRD #1886)

This page is the design for PRD #1886's first implementation step: agents stop being handed the endpoint the TUI and the desktop app use, the daemon refuses client-only requests that come from an agent's pane, and the verbs agents legitimately use keep working, scoped to the caller. It was written on 2026-12-07, against `origin/main` at `38059054a`, before any code changed; every `file:line` below refers to that commit. The PRD and its decision records live in [issue #1886](https://github.com/vfarcic/dot-agent-deck/issues/1886). The binding ones for this page are the maintainer's decision of 2026-12-07 ([comment 7498740449](https://github.com/vfarcic/dot-agent-deck/issues/1886#issuecomment-7498740449): existing users of released features are not affected, or confirm once, permanently, in both clients) and the orchestrator's decisions of the same day ([comment 7498723011](https://github.com/vfarcic/dot-agent-deck/issues/1886#issuecomment-7498723011)). Where this page refines one of the orchestrator's decisions, [section 12](#12-decisions-taken-here-and-questions-left-open) says so and why.

The evidence for why this matters (threat scenarios T2 and T3) is PRD #634's discovery record, [`execution-authority.md`](execution-authority.md). Posture inheritance, the PRD's second milestone, waits for #1887 and is not designed here.

## Summary

- **Two endpoints.** The daemon keeps its client endpoint (the attach socket the TUI and the desktop app use) and gains an **agent endpoint**: a third listener that speaks the same attach protocol and serves only the agent set ([section 3](#3-the-agent-set-and-the-refusal)). An agent's pane is handed the agent endpoint in `DOT_AGENT_DECK_ATTACH_SOCKET`, so the client endpoint is not handed to agents, while a released `dot-agent-deck` CLI in a pane, old or new, keeps reaching every request the agent set serves ([section 4](#4-how-agent-verbs-reach-the-daemon)).
- **Enforcement is by who is calling.** On the client endpoint, a request whose sender runs in an **agent pane** (the PRD #1790 process-ancestry walk, extended to say which pane) gets the agent set and nothing else; on the agent endpoint every caller gets the agent set. A person (the TUI, the desktop app, a terminal outside the deck, and a person's own plain shell pane) is unaffected ([section 2](#2-who-is-calling)).
- **The refusal** is one sentence on the existing error channel, the same on both endpoints, and the binary `KIND_SHUTDOWN` frame is refused the same way.
- **Scoping.** The hook-socket verbs already act only for the caller, its own orchestration or its own dispatched units, apart from two messaging features that are deliberately wider and stay so. Two gaps are closed: `close` with no caller claim from an agent's pane no longer acts as the person, and the deck-wide agent listing no longer carries each agent's prompts to an agent ([section 5](#5-scoping-of-every-agent-verb)).
- **Inventory.** 33 command rows from the role templates, the injected contexts and seeds, the skills and the agent integrations: 30 unchanged, 2 scoped with no visible effect, 1 needs the one-time confirmation: **an agent stopping the deck it runs in** ([section 6](#6-inventory-every-deck-command-released-workflows-have-agents-use)).
- **The confirmation** is asked the first time an agent tries it, in the TUI and the desktop app (by voice too), remembered permanently in daemon-owned state that only a client-only request can write ([section 7](#7-the-one-time-confirmation)).
- **Contract.** No `PROTOCOL_VERSION` bump. Two declared semantic breaks under `changelog.d/1886.breaking.md`: `1886-client-only-requests-refused-from-agent-panes` and `1886-agent-deck-stop-asks-the-person`. No `KNOWN_EFFECTS` entry: the cross-version harness sends no refused request from a pane ([section 8](#8-contract-classification-claudemd-rule-12)).

## 1. What changes, in one table

| | before | after |
| --- | --- | --- |
| `DOT_AGENT_DECK_ATTACH_SOCKET` in an agent pane | the client endpoint (`src/agent_pty.rs:16312-16336`) | the agent endpoint |
| `DOT_AGENT_DECK_ATTACH_SOCKET` in a person's plain shell pane | the client endpoint | the client endpoint (unchanged) |
| a client-only request from an agent pane, on the client endpoint | served (all but a handful of the 61 request kinds check nothing about the caller) | refused, [section 3](#3-the-agent-set-and-the-refusal) |
| any request on the agent endpoint | (no such endpoint) | the agent set, the rest refused |
| `close` with no caller claim from an agent pane | treated as the person (`src/close_agents.rs:420-422`) | refused |
| `ListAgents` from an agent | every record with its live session (prompts, active tool) | every record, without the live session |
| an agent stopping the deck it runs in | served | asks the person once, then as they answered |
| the TUI, the desktop app, a terminal outside the deck | served | served (unchanged) |

## 2. Who is calling

### 2.1 The classification

`src/request_origin.rs` already answers whether the process on the other end of an attach connection runs in one of this daemon's panes: it reads the peer pid from the kernel (`SO_PEERCRED` on Linux, `LOCAL_PEERPID` on macOS, `GetNamedPipeClientProcessId` on Windows) and walks its parents and sessions against the daemon's pane processes (`classify_with`, `src/request_origin.rs:229-274`). The five person-only interrupted-work verbs use it through `from_agent_or_pane` (`src/daemon_protocol.rs:5272-5281`). This design keeps that walk as the one definition of "this request came from a pane" and extends it to say **which** pane:

- `classify_with` gains a sibling, `place_with`, returning `Placement::{Person, Pane { leader: Option<u32> }, Unknown}`. `leader` is the pane process or session leader the walk matched; it is `None` only when the match was "descends from the daemon" with no recorded leader on the way (a pane between its fork and its publication). `Origin` and `is_person()` stay as they are, so the five person-only verbs keep their behaviour and their fail-closed `Unknown`.
- The registry records, at spawn, what kind of pane each leader belongs to: `PaneKind::Agent` or `PaneKind::PersonShell` ([2.3](#23-a-persons-plain-shell-pane)). The kind is kept beside the leader pid for as long as `PaneProcesses::ended` keeps the pid, so a member of an ended pane's session is judged by the pane it belonged to.
- From those, every attach connection gets a **caller class**: `Client` or `AgentPane { pane_id: Option<String> }`.

| connection | `Placement` | caller class |
| --- | --- | --- |
| agent endpoint | (not consulted) | `AgentPane` (pane from the walk when it names one, for logging) |
| client endpoint | `Person` | `Client` |
| client endpoint | `Pane` whose leader is a `PersonShell` pane | `Client` |
| client endpoint | `Pane` whose leader is an `Agent` pane, or no leader | `AgentPane` |
| client endpoint | `Unknown` | `Client`, logged at `warn!` |

The class is computed once per connection, off the async worker (`of_stream_off_worker` already does that), on the first request that needs it, and reused for a `Hello` follow-on on the same connection. A TUI holds a few long-lived connections, so the cost is one walk per connection, not per frame.

### 2.2 `Origin::Unknown` is admitted on the client endpoint

The five person-only verbs refuse `Unknown` (fail closed), and keep doing so. The client-only gate admits it, for three reasons:

- `Unknown` is what a person's client gets wherever the walk cannot reach the top of the tree: on a Unix other than Linux and macOS a person's client is `Unknown` (`parent_pid_of` answers `None` there, `src/platform/proc/unix.rs:742-745`), and a host that hides other users' processes (`hidepid`) leaves a parent owned by root unreadable. Refusing `Unknown` would refuse the TUI and the desktop app there, which the maintainer's decision forbids.
- Producing `Unknown` on purpose buys an agent nothing it does not already have: a double fork with `setsid` reparents a process to init, where the walk answers `Person` (`src/request_origin.rs:117-120` accepts that residual).
- Windows does not produce `Unknown` for an unfollowable parent: `parent_pid_of` answers `Some(0)` there and the walk ends `Person` (`src/platform/proc/windows.rs:704-729`). So Windows clients are `Client` already; the Windows residual is the other way round ([section 9](#9-agent-parity-claudemd-rule-20)).

A request that carries a pane claim (`caller: Some(CallerClaim)`) is judged by its claim where its handler reads one (`close`, `inbox send`, the interrupted-work verbs), as today; the gate itself classifies by process, not by claim, so a person's shell pane whose CLI copies the pane's identity into a claim is still `Client` to the gate.

### 2.3 A person's plain shell pane

`from_agent_or_pane` counts every process the daemon started in a pane, a plain shell pane included (`src/request_origin.rs:44-50`). For the five person-only verbs that is a decision of PRD #1790 and stays. Applied to every client-only request it would refuse a person who types `dot-agent-deck daemon stop`, `dot-agent-deck schedule run-now`, `dot-agent-deck card list` or `dot-agent-deck` (the TUI) into a deck shell pane, all of which work today, so under the maintainer's rule it cannot be applied as is. This design therefore classifies by pane kind:

- **`PersonShell`**: a pane started by a client request from a `Client` caller (`StartAgent` / `StartPreparedAgent` from the TUI or the desktop app, or a restore of such a pane), whose spawn named no recognised agent (`AgentRecord::agent_type` is `None`, or the registry's no-agent spec), and which is not an orchestration role (`tab_membership` is not `Orchestration`), not a dispatched unit, not an authoring seed (`authoring_kind` is `None`) and not a schedule fire. That is a shell pane, or another non-agent command a person opened.
- **`Agent`**: every other pane: a recognised agent, any orchestration role, any dispatched unit, any authoring seed, any schedule fire, and any pane started by a request whose caller class was `AgentPane`.

A person's shell pane keeps the client endpoint in its environment and is `Client` to the gate, so nothing a person does there changes. The residual is that an agent a person starts by hand in a shell pane (typing `claude`) runs with that pane's class: the deck did not start it as an agent, which is the same position as an agent run in a terminal outside the deck, and matches how other deck features treat an agent typed into a shell pane (`docs/orchestration-delivery.md:95`). [Section 12](#12-decisions-taken-here-and-questions-left-open) records this as a refinement of the orchestrator's "one definition across verbs".

### 2.4 Nested clients and other daemons

- A TUI or desktop app started inside an **agent** pane and attached to the same daemon is `AgentPane` and gets only the agent set. No released workflow does this: the `run-dot-agent-deck` skill and the desktop driver start a sandbox daemon of their own ([2.4, next bullet](#24-nested-clients-and-other-daemons)).
- A client attached to a **different** daemon is judged by that daemon's panes (`src/request_origin.rs:53-55`). So a sandbox daemon an agent starts (`run-dot-agent-deck/driver.sh:43-48`, `verify-pr`'s previous-release daemon, the desktop driver's harness, `cargo xver`) sees the agent as a person and serves it in full, as today. This is what keeps those skills unchanged; it is also why one deck's gate does not protect another deck on the same machine ([section 11](#11-what-stays-out)).

## 3. The agent set and the refusal

### 3.1 The decision per request kind

One function, `agent_access(&AttachRequest) -> AgentAccess`, decides, as an exhaustive `match` with no wildcard arm, so a new `AttachRequest` variant does not compile until someone classifies it. It is consulted only when the caller class is `AgentPane`.

| `AgentAccess` | request kinds | behaviour for an agent caller |
| --- | --- | --- |
| `Allowed` | `Hello`, `AddressedMessage`, `AgentCardCatalog`, `ListInterruptedWork`, `ShowInterrupted`, `ReloadSchedules` | served exactly as today |
| `AllowedScoped` | `ListAgents`, `CloseAgents` | served with the scoping of [section 5](#5-scoping-of-every-agent-verb): `ListAgents` without the live session join; `CloseAgents` refused when it carries no claim |
| `OwnRefusal` | `ReclaimInterrupted`, `DismissInterrupted`, `RestoreInterrupted`, `StartOverInterrupted`, `SendSavedTask` | passed to their handlers with `from_agent = true`, which refuse with their existing sentences (`restore_refusal_sentence`, `src/interrupted_work.rs:1587-1591`), unchanged |
| `Consent(StopDeck)` | `StopDaemon` (and the `KIND_SHUTDOWN` frame, [3.3](#33-binary-frames)) | [section 7](#7-the-one-time-confirmation) |
| `Refused` | every other kind: `StartAgent`, `StopAgent`, `ListOutcomes`, `AttachStream`, `Snapshot`, `Resize`, `SetAgentLabel`, `SubscribeEvents`, `SubscribeEventsWithSnapshot`, `SubscribeTurnReplies`, `RunNow`, `DispatchWorktreeClosePreview`, `ListProjects`, `ResolveProject`, `PrepareOrchestration`, `PrepareWorkflow`, `StartPreparedAgent`, `FocusGained`, `AnswerQuestion`, `RecordOrchestratorContext`, `ListDirectories`, `NewAgentOptions`, `SeedLastCommand`, `ProjectTrustState`, `ApproveProjectTrust`, `SetProjectRoleCommands`, `DenyTrustRequest`, `PostMessage`, `GenerateConfig`, `InboxRetry`, `InboxCancel`, `ListInbox`, `RestartDaemon`, `HostMetrics`, `ListAgentCards`, `InvokeCardAction`, `InvokeCardActionBatch`, `CardCatalogEdit`, `AgentOpened`, `ListFleetViews`, `RequestFleetView`, `SendFleetViewMessage`, `TypedPress`, `TypedCardActionBatch`, `CancelTypedPress`, `TypedPressStatus`, `FleetControl`, and the new `AnswerAgentPermission` of [section 7](#7-the-one-time-confirmation) | the refusal below; the request is not acted on |

That is the 61 kinds of today's `AttachRequest` (`src/daemon_protocol.rs:2599-4126`) plus `AnswerAgentPermission`: 6 `Allowed`, 2 `AllowedScoped`, 5 `OwnRefusal`, 1 `Consent`, 48 `Refused`. Why the `Allowed` reads stay deck-wide is in [section 5](#5-scoping-of-every-agent-verb) and [section 11](#11-what-stays-out).

### 3.2 The refusal

A refused request is answered on the existing channel, `AttachResponse::err(..)` in a `KIND_RESP` frame, the channel the `KIND_SHUTDOWN` restart refusal already uses (`src/daemon_protocol.rs:7684-7701`), so a client of any version reports it as a failed request with the text. The text is one constant, `CLIENT_ONLY_REFUSED_FROM_AGENT` in `src/daemon_protocol.rs`:

> Refused: this request came from an agent in a deck pane, and only the TUI, the desktop app or a terminal outside the deck can make it. Ask the person to do it there.

It names no request kind, so one constant serves every row and a test can match it exactly. The daemon logs each refusal once, at `warn!`, with `request` (the variant's name), `endpoint` (`client` or `agent`) and `pane` (the pane id from the walk, or `unknown`), so a `KNOWN_EFFECTS` witness could name the pane if a future tell ever meets it.

### 3.3 Binary frames

- **`KIND_SHUTDOWN`** arrives before any request (`src/daemon_protocol.rs:7675`), so the caller class is computed for it too. From an `AgentPane` caller it is treated as `Consent(StopDeck)`: refused with the [section 7](#7-the-one-time-confirmation) text in a `KIND_RESP` error unless the person allowed agents to stop the deck, in which case it is served as today. A refusal is a `KIND_RESP` error, which `DaemonClient::send_shutdown` already reports as a failed stop with the message.
- **`KIND_STREAM_IN`** flows only after an `AttachStream` request on the same connection (`src/daemon_protocol.rs:12284`); `AttachStream` is `Refused`, so typing into a pane is refused with it. A first frame that is neither `KIND_REQ` nor `KIND_SHUTDOWN` keeps its existing "expected REQ frame" error.
- A `Hello` follow-on (PRD #1589) is served as a fresh connection's first frame (`src/daemon_protocol.rs:7649-7656`) and goes through the same gate.

## 4. How agent verbs reach the daemon

### 4.1 What uses the attach protocol from a pane today

Every hook-socket verb already reaches the daemon through `DOT_AGENT_DECK_SOCKET`, which stays injected (`src/agent_pty.rs:16305-16311`). The CLI verbs that speak the attach protocol and that a released workflow runs in an agent pane are: `close` (`CloseAgents`, `src/close_cli.rs:218-260`), `inbox send` (`AddressedMessage`, `src/roles_cli.rs:286-301`), `roles` (`ListAgents`, `src/roles_cli.rs:234`), `card publish --field`'s best-effort catalog lookup (`AgentCardCatalog`, `src/agent_cards_cli.rs:339-370`), the reload after `schedule add` / `schedule update` (`ReloadSchedules`, `src/main.rs:5353-5363`), `interrupted list` / `show` (advised to agents by `src/work_done_text.rs:285-287` and `src/dispatched_units.rs:702`), and `daemon stop` (`Hello`, `ListAgents`, `StopDaemon`, `src/daemon_stop.rs`). Each finds the endpoint as `DOT_AGENT_DECK_ATTACH_SOCKET`, else the default path, with no error when the variable is absent (`resolve_attach_socket_path`, `src/platform/paths.rs:2622`).

### 4.2 The options

- **(i) New hook-socket variants**, advertised through `HookCapabilitiesReply` (CLAUDE.md rule 18's capability-gated rung). Withdraw the variable from agent panes; the new CLI sends `close`, `inbox send`, `roles`, the catalog lookup, the schedule reload, `interrupted list/show` and `daemon stop` as hook messages (one generic envelope variant carrying an `AttachRequest`, or seven variants).
- **(ii) Keep them on the attach protocol, and hand the pane a different endpoint**: a third listener, the agent endpoint, serving only the agent set, named to the pane by the same `DOT_AGENT_DECK_ATTACH_SOCKET`.

### 4.3 The choice: (ii), the agent endpoint

The deciding case is a **released CLI that is older than the daemon**, running in an agent pane: a released hook, skill or integration calling whatever `dot-agent-deck` is first on the pane's `PATH`. The maintainer's rule says it keeps working or falls under the confirmation.

- Under (i), the variable is gone, so an older `close`, `inbox send` or `roles` falls back to the **default** attach path. Where the daemon listens on its default path that is the same daemon, which must then keep serving the old verbs on the client endpoint; where it listens elsewhere (a daemon started with `DOT_AGENT_DECK_ATTACH_SOCKET`, as a service unit or a remote deck's port socket is, `src/remote_daemon.rs:450`, `src/daemon_service.rs:56-57`), the old CLI reaches another deck or none, and `close` and `inbox send` hand that other deck this pane's capability token. PRD #1589 D8 already decided a pane must never fall back to the operator's default (`src/agent_pty.rs:16313-16319`), for exactly this reason.
- Under (ii), the older CLI reads the same variable, finds the agent endpoint, speaks the frames it always spoke, and is served the agent set. No CLI needs a change to route its requests: a new CLI behaves the same way, and the routing is all daemon-side (the one CLI change, [7.4](#74-daemon-stop---force-from-an-agent-pane), is about `--force`, not routing).
- (ii) needs no new wire shape at all; (i) needs a new hook variant and client-side routing that has to tell "a pane of a new daemon" from "a pane of an old daemon" from "a person's terminal".
- (i)'s one advantage, a token on every agent request, is not needed: the verbs that act for a caller (`close`, `inbox send`, the interrupted-work verbs) already carry an attested claim (`src/close_agents.rs:416-456`), and the others are reads, the schedule reload, or the consent-gated stop.

The cost of (ii) is a third listener: bound beside the attach socket with the same permissions (`0600` in a `0700` directory on Unix, the attach pipe's ACL on Windows), carried across `restart-daemon`'s exec like the other two, removed on exit, and probed for staleness like them. Its path is the attach path's file name with `-agent` before the extension (`dot-agent-deck-attach.sock` → `dot-agent-deck-attach-agent.sock`; the Windows pipe name gets the same suffix). A bind failure fails startup as an attach bind failure does, so a pane is not handed an agent endpoint the daemon failed to bind; a daemon with no attach listener (`AttachEndpoint::NoListener`) hands its agent panes `UNREACHABLE_ATTACH_SOCKET`, as it does today.

### 4.4 The variable, per pane kind

- Agent pane: `DOT_AGENT_DECK_ATTACH_SOCKET` = the agent endpoint. The daemon **overwrites** a value the spawn request or a replayed `spawn_env` supplies, unlike today's "only fill the gap" (`src/agent_pty.rs:16299-16303`): a respawn replaying an environment captured before an upgrade, or a request that names the client endpoint, must not hand it back. A test that needs a pane on a socket of its own pins the daemon's sockets, not the pane's.
- Person's shell pane: the client endpoint, as today, with today's "only fill the gap" rule.
- The other identity variables (`DOT_AGENT_DECK_SOCKET`, `DOT_AGENT_DECK_PANE_ID`, `DOT_AGENT_DECK_AGENT_ID`, `DOT_AGENT_DECK_PANE_CAPABILITY`, `DOT_AGENT_DECK_INBOX_SPOOL`) are unchanged for both kinds.

### 4.5 Cross-version cases

| combination | what happens |
| --- | --- |
| new CLI in an agent pane, new daemon | the variable names the agent endpoint; agent verbs served, client-only refused |
| new CLI in an agent pane of an older daemon | the older daemon put its client endpoint in the variable; everything is served as before |
| older CLI in an agent pane, new daemon | the variable names the agent endpoint; the older CLI's `close`, `inbox send`, `roles`, catalog lookup, schedule reload and `interrupted list/show` are served; its client-only requests are refused, and its `daemon stop` asks the person ([section 7](#7-the-one-time-confirmation)). Older hooks and integrations use the hook socket only and are unchanged |
| panes an older daemon spawned, served after an upgrade by a new daemon | their environment still names the client endpoint; the gate classifies them by process as `AgentPane` and serves them the agent set there, which is why the client endpoint serves the agent set rather than refusing every agent request |
| new TUI or desktop app, older daemon | unchanged; the confirmation UI is gated on the `agent-permissions` capability and never appears |
| older TUI or desktop app, new daemon | served in full (they are `Client`); they cannot show the confirmation, so a pending one waits until a current client attaches ([section 7](#7-the-one-time-confirmation)). The older desktop's handshake sees two `CONTRACT_BREAKS` entries it does not list and shows its existing contract prompt, as for any declared break |

## 5. Scoping of every agent verb

### 5.1 Hook-socket verbs

Every `DaemonMessage` is gated by `hook_provenance::classify` (`src/daemon.rs:7657`): the token names the pane, and a message claiming another pane is refused. Each handler then acts on:

| verb | handler | scope | status |
| --- | --- | --- | --- |
| `Delegate` | `src/state.rs:12997` | own orchestration: the caller must be its orchestration's orchestrator (`refuse_unless_orchestrator_caller`, `src/state.rs:13007`), targets are workers of the same instance (`src/state.rs:12851`) | scoped |
| `WorkDone` (no task id) | `src/task_completion.rs:272` | self: a note to the caller's own orchestrator or dispatcher, completing nothing (decision 3 of the orchestrator, unchanged) | scoped |
| `WorkDoneTask` | `src/task_completion.rs:327` | self: the task must be bound to this pane and agent generation (`src/inbox_claims.rs:382`) | scoped |
| `Dispatch`, `ListTargets` | `src/daemon.rs:8636`, `:9420` | creates the caller's own units, recording `dispatcher { pane_id, agent_id }` (`src/dispatch.rs:1537`); `ListTargets` reads a directory's config targets | scoped |
| `RestartRole`, `SpawnRole` | `src/state.rs:13662`, `:14021` | own orchestration (`refuse_unless_orchestrator_caller`, `src/state.rs:13711`, `:14052`) | scoped |
| `InboxWait`, `InboxReceiptWait`, `InboxAnnounce`, `InboxFetch`, `InboxReceiptFetch`, `InboxCommitted`, `InboxReceipts`, `Ack`, `InboxComplete`, `InboxRelease` | `src/daemon.rs:7916-8330`, `:9277`, `src/inbox_pubsub.rs:610` | self: attested agent required and must match the claim (`src/daemon.rs:7854`, `:7876`) | scoped |
| `InboxList` | `src/daemon.rs:7202` | self; `--all` only for an orchestrator, over its own orchestration (`src/daemon.rs:7211`) | scoped |
| `InboxPublish`, `InboxOffer` | `src/inbox_pubsub.rs:390`, `:509` | the sender's whole dispatch tree (`resolve_scope`, `src/inbox.rs:2135`), siblings and root dispatcher included; offers only from an orchestrator or dispatcher (`src/inbox_pubsub.rs:247`) | wider by design, kept ([5.3](#53-gaps-and-what-this-pr-does-about-each)) |
| `Question` | `src/daemon.rs:2910` | self: the event's pane is forced to the attested pane | scoped |
| `CardPublish` | `src/agent_cards.rs:3637` | self: writes the slot `entry_key(pane_id, agent_id)` | scoped |
| `FleetViewSend` | `src/fleet_view_store.rs:1817` | own units: only a live dispatcher (`src/fleet_view_store.rs:734`), showing units it dispatched (`:1072`) | scoped |
| `HookCapabilities`, `InputMode`, `GetSeed`, `ComposerInvocation` | `src/daemon.rs:8989`, `:9192`, `:9325`, `:9060` | self or no target | scoped |

### 5.2 Attach-protocol verbs in the agent set

| verb | scope for an agent caller | change |
| --- | --- | --- |
| `CloseAgents` (`close`) | own dispatched units only: never its own pane or orchestration (`src/close_agents.rs:869-879`), only units its own generation dispatched (`authorize`, `src/dispatched_units.rs:826-857`); `close --all` lists only its own (`src/close_agents.rs:724-731`) | a request with **no claim** from an `AgentPane` caller is refused (today `establish_caller` takes it for the person, `src/close_agents.rs:420-422`, and the person may close any pane or orchestration, `--force` clearing the forceable refusals) |
| `AddressedMessage` (`inbox send`) | acts as the caller: the claim is required and attested (`src/orchestrator_address.rs:1012-1016`), the sender's identity on the message is the daemon's; reaches another orchestration's orchestrator or a standalone agent, never a worker, never its own orchestration (`src/orchestrator_address.rs:500-527`) | none: cross-orchestration messaging is the released feature (`docs/orchestration-delegation.md`) |
| `ListAgents` (`roles`, `daemon stop`'s check) | deck-wide directory of agents: ids, names, folders, roles, orchestrations | the live session join (`attach_live_sessions`, `src/daemon_protocol.rs:7887`) is skipped for an agent caller, so `live` (status, active tool, `first_prompts`, `last_user_prompt`, `src/state.rs:908-985`) is `None`. `roles` reads only `pane_id_env`, `display_name`, `cwd` and `tab_membership` (`src/roles_cli.rs:63-90`, `src/orchestrator_address.rs:240-260`), and `daemon stop` reads record ids and `orchestration_roles`, so neither prints anything different |
| `AgentCardCatalog` | the deck-wide card-action catalog, which holds no per-agent data | none |
| `ListInterruptedWork`, `ShowInterrupted` | deck-wide | none ([5.3](#53-gaps-and-what-this-pr-does-about-each), last row) |
| `ReloadSchedules` | re-reads the schedules file the caller's own `schedule add` already wrote | none ([section 11](#11-what-stays-out)) |
| `StopDaemon`, `KIND_SHUTDOWN` | the deck itself | asks the person once ([section 7](#7-the-one-time-confirmation)) |

### 5.3 Gaps, and what this PR does about each

| gap | where | this PR |
| --- | --- | --- |
| `close` with no claim acts as the person | `src/close_agents.rs:420-422`; the `CloseAgents` arm passes `caller` through without an origin check (`src/daemon_protocol.rs:9119-9145`) | closed: refused from an `AgentPane` caller on either endpoint, with the text below. No released workflow sends it (`close_cli` builds the claim from the pane's environment, `src/close_cli.rs:122-140`) |
| most attach requests check nothing about the caller, including `StopAgent`, `AttachStream`, `Snapshot`, `AnswerQuestion`, `InvokeCardAction`, `PostMessage`, `ListInbox` with every pane's bodies | `handle_connection`, `src/daemon_protocol.rs:7636` onward | closed by [section 3](#3-the-agent-set-and-the-refusal). `card act`'s only refusal today is client-side, on `DOT_AGENT_DECK_PANE_ID` (`src/agent_cards_cli.rs:498`) |
| `ListAgents` hands every agent every other agent's prompts | `src/daemon_protocol.rs:7859-7890` | closed: no live session join for an agent caller |
| `InboxPublish` / `InboxOffer` reach the whole dispatch tree | `src/inbox.rs:2135` | kept: tree-wide topics and offers are PRD #1666 S11's released design, and narrowing them would change what a released workflow delivers. They act as the caller (attested sender) |
| `inbox send` crosses orchestrations | `src/orchestrator_address.rs` | kept, same reason |
| a pane id never issued a hook token is admitted on the hook socket (`Unattested`) | `src/hook_provenance.rs:717`; `resolve_dispatch_caller`'s fallback, `src/daemon.rs:5883` | the implementing PR confirms that every spawn path issues a token, the `PersonShell` path included; a path that does not is a gap to close in the same PR, since `Unattested` then reads as any pane id the sender names |
| `interrupted list` / `show` are deck-wide reads, including saved reports' text | `src/daemon_protocol.rs:8985`, `:8997` | kept for this PR: the text agents are given points dispatchers at it for units a restart interrupted (`src/dispatched_units.rs:702`, `:728`), and those units were dispatched by an agent generation the restart replaced, so a scope by dispatcher generation would hide exactly what the hint sends them to. Listed as a follow-up in [section 11](#11-what-stays-out) |

The claimless-close refusal text, `CLOSE_REFUSED_NO_CLAIM_FROM_AGENT` in `src/close_agents.rs`:

> refused: this close came from an agent's deck pane without that pane's identity, so it closes nothing. Run it with the pane's own environment, or ask the person to close it from the TUI, the desktop app or a terminal outside the deck.

It is a `CloseRefusal` with `reason: CloseRefusalReason::NotAttested`, so the CLI's existing exit code and rendering apply.

## 6. Inventory: every deck command released workflows have agents use

Swept on 2026-12-07: the role templates in `.dot-agent-deck.toml` and `assets/roles.toml`, `assets/config_gen_prompt.md`, the orchestrator context (`src/orchestrator_context.rs`), the dispatcher and authoring seeds (`src/authoring_seeds.rs`), the text the daemon appends to tasks and refusals (`src/state.rs` `work_done_footer`, `src/dispatch.rs` `dispatch_prompt`, `src/card_catalog.rs:1748` `dispatch_text`, `src/fleet_view_store.rs:132-138`, `src/work_done_text.rs`, `src/project_trust.rs`, `src/doorbell.rs`), every `SKILL.md` and script under `.claude/skills/`, `CLAUDE.md`, and the agent integrations (Claude Code, Devin and Antigravity hooks, Codex hooks and `wrap`, the OpenCode plugin, the Pi extension). "Who" names the agent that runs it in a pane. Socket "hook" is `DOT_AGENT_DECK_SOCKET`; "attach" is what `DOT_AGENT_DECK_ATTACH_SOCKET` names, the agent endpoint after this PR.

| # | command as used | request(s), socket | who, and where they are told | classification |
| --- | --- | --- | --- | --- |
| 1 | `work-done --task-id <id> --task-file …` / `--task …` | `HookCapabilities` + `WorkDoneTask`, hook | workers (`src/state.rs:3029-3051`, appended to every task; `.dot-agent-deck.toml`, 11 lines; `assets/roles.toml`); Pi's `work_done` tool (`pi-extension/src/orchestrator.ts:169`) | unchanged |
| 2 | `work-done --done …`, `work-done` with no id | `WorkDone`, hook | orchestrators (`src/orchestrator_context.rs:181-183`, `:314`), single dispatched units (`src/dispatch.rs:1078-1091`), skills (`issue-queue`, `pr-create`, `reproduce-first`) | unchanged |
| 3 | `delegate --to … --task-file …` (`--supersede`) | `Delegate`, hook | orchestrators (`src/orchestrator_context.rs:132-238`; daemon notices in `src/state.rs`); Pi's `delegate` tool (`pi-extension/src/orchestrator.ts:149`); the config generator writes the line into templates (`assets/config_gen_prompt.md:5`, `:50`) | unchanged |
| 4 | `pane restart <role>`, `pane spawn <role>` | `RestartRole`, `SpawnRole`, hook | orchestrators (`src/orchestrator_context.rs:247-249`; `src/state.rs:3373`, `:5888`, `:6025`, `:14158`) | unchanged |
| 5 | `dispatch <name> (--single … \| --orchestration …) --task-file …` | `Dispatch` (+ `HookCapabilities` for `--command` / `--agent`), hook | dispatchers (`src/authoring_seeds.rs:106-143`); `issue-queue`, `prd-queue`, `pr-review-queue`, `code-cleanup` skills | unchanged |
| 6 | `dispatch --list-targets [--dir]` | `ListTargets`, hook | dispatchers (`src/authoring_seeds.rs:110`, `:121`); `dispatch-shape` skill | unchanged |
| 7 | `inbox fetch` (`--json`, `--doorbell …`) | `InboxReceipts` + `InboxReceiptFetch`, or `InboxFetch`, hook | every agent, prompted by the doorbell line the deck types (`src/doorbell.rs:125-147`); OpenCode plugin and Pi extension | unchanged |
| 8 | `inbox wait …`, `inbox announce …` | `InboxWait` / `InboxReceiptWait`, `InboxAnnounce`, hook | Claude Code's `asyncRewake` hook (`src/hooks_manage.rs:219`); OpenCode and Pi watchers | unchanged |
| 9 | `inbox list --all` | `InboxList`, hook | orchestrators (`src/state.rs:3321-3322`); the cross-version harness's orchestrator pane | unchanged |
| 10 | `hook --agent <agent>` | agent events, `Question`, `InboxAnnounce`, hook | Claude Code, Codex, Devin, Antigravity and OpenCode integrations (`src/hooks_manage.rs:902`, `src/codex_hooks_manage.rs:95`, `src/devin_hooks_manage.rs:72`, `src/antigravity_hooks_manage.rs:48`, `src/opencode_manage.rs:470`) | unchanged |
| 11 | `await-answer --agent opencode\|pi` | `Question`, hook | OpenCode plugin, Pi extension | unchanged |
| 12 | `agent-event --type …` | agent event, hook | Pi extension (`pi-extension/src/orchestrator.ts:194`, `:231`) | unchanged |
| 13 | `wrap --agent codex -- codex …` | agent events, hook | the Codex pane's root process (`src/wrap.rs`) | unchanged |
| 14 | `card publish …` | `HookCapabilities` + `CardPublish`, hook; with `--field`, `AgentCardCatalog`, attach | every dispatched unit (`src/card_catalog.rs:1752-1753`, appended by `src/dispatch.rs:1009-1018`) | unchanged |
| 15 | `fleet catalog …` | none (reads files) | dispatchers asked by the fleet view (`src/fleet_view_store.rs:132-138`) | unchanged |
| 16 | `fleet send --file …` | `HookCapabilities` + `FleetViewSend`, hook | dispatchers (same) | unchanged |
| 17 | `inbox send --folder … --text …` | `Hello` + `AddressedMessage`, attach, with claim | orchestrators and standalone agents replying (`src/orchestrator_context.rs:259-266`, `src/orchestrator_address.rs:673`, `:817`); a dispatcher relaying to a unit (`issue-queue` SKILL.md:381) | unchanged |
| 18 | `roles`, `roles --json` | `ListAgents`, attach | orchestrators and messaging agents (`src/orchestrator_context.rs:269-270`, `src/orchestrator_address.rs:477-833`); the `tag-release` cleanup, which protects every folder a live agent works in (`.claude/skills/tag-release/cleanup.sh:744-745`) | **scoped with no visible effect**: deck-wide as before, without the live session, which neither caller reads ([5.2](#52-attach-protocol-verbs-in-the-agent-set)) |
| 19 | `close <name>`, `close --all [--json] [--yes]`, `close --unit-id …` | `Hello` + `CloseAgents`, attach, with claim | dispatchers (`src/authoring_seeds.rs:146`; `issue-queue` SKILL.md:267, `:455`, `:472`; `code-cleanup` SKILL.md:341) | **scoped with no visible effect**: already limited to the caller's own units; only the claimless form is newly refused, and no released workflow sends it |
| 20 | `schedule add …`, `schedule update …` | writes the schedules file, then `ReloadSchedules`, attach | the schedule-authoring agent (`src/authoring_seeds.rs:82`, `:260`) | unchanged |
| 21 | `remote list`, `remote add … --service`, `remote test`, `remote doctor`, `docs remote-requirements`, `docs remote-recipes` | none on the local daemon (files, ssh to the remote host) | the add-deck agent (`src/authoring_seeds.rs:184-206`) | unchanged |
| 22 | `worktree list --json` | none (git) | dispatchers (`issue-queue` SKILL.md:456, `code-cleanup` SKILL.md:341) | unchanged |
| 23 | `interrupted list`, `interrupted show <id>` | `ListInterruptedWork`, `ShowInterrupted`, attach | agents after a failed `work-done` or a `close` refusal (`src/work_done_text.rs:285-287`, `src/dispatch.rs:1663`, `src/dispatched_units.rs:702`, `:728`) | unchanged |
| 24 | `interrupted reclaim / dismiss / restore / start-over`, `send-saved-task` | attach, person-only since PRD #1790 | the person (refused from a pane today) | unchanged |
| 25 | `trust approve <dir> --orchestration <o>` | none (writes the approvals store; the CLI refuses inside a deck pane, `src/trust_cli.rs:30-40`) | the person, "from a terminal outside the deck"; the agent waits for the deck's notice (`src/project_trust.rs:629-680`) | unchanged |
| 26 | `connect <name>` | none locally | the person, "from their own terminal" (`src/authoring_seeds.rs:206-208`) | unchanged |
| 27 | `hooks install --agent …` | none (agent config files) | remedy printed on a hook's stderr (`src/inbox_oneshot.rs:1284-1292`) | unchanged |
| 28 | `docs <topic>` | none | agents reading the embedded docs | unchanged |
| 29 | `init`, `validate`, the TUI, against a sandbox daemon | the sandbox daemon's own sockets | the agent running `run-dot-agent-deck` (`driver.sh:43-98`) | unchanged: the agent is a person to the sandbox daemon ([2.4](#24-nested-clients-and-other-daemons)) |
| 30 | a previous-release daemon and the branch TUI; `daemon stop --force` under a sandbox's environment | another daemon's sockets | the agent following CLAUDE.md rule 12 / `verify-pr`; the desktop driver's harness (`docs/develop/desktop-gui.md:2110`) | unchanged, same reason |
| 31 | `daemon stop`, `daemon restart`, against the deck the agent runs in | `Hello`, `ListAgents`, `StopDaemon`, attach | an agent following CLAUDE.md rule 15 (`./target/debug/dot-agent-deck daemon stop` while `tauri dev` runs, when that dev daemon also runs the agent) or the remedy in `deck_unavailable` (`src/work_done_text.rs:131-140`) | **needs the one-time confirmation** ([section 7](#7-the-one-time-confirmation)) |
| 32 | (the deck typing `… run: dot-agent-deck inbox fetch` into a pane) | the daemon's own write, not an agent's request | the doorbell (`src/doorbell.rs:125-147`) | unchanged |
| 33 | the agent integrations themselves: screens, other panes, the client endpoint | none: no integration uses the attach protocol or reads screens | Pi extension, OpenCode plugin, Claude Code / Codex / Devin / Antigravity hooks | unchanged |

Counts: 33 rows; 30 unchanged; 2 scoped with no visible effect (rows 18 and 19); 1 needs the one-time confirmation (row 31). No skill, template, seed or integration was found running `schedule run-now`, `card act`, `card list`, `daemon restart-installed`, `fleet` control or any typing or screen read against the deck it runs in.

## 7. The one-time confirmation

### 7.1 What it gates

One behaviour, row 31: an `AgentPane` caller sending `StopDaemon`, or a `KIND_SHUTDOWN` frame, to the daemon that runs it. Its key is `stop-deck`. `RestartDaemon` (the hidden `daemon restart-installed`) is not gated but refused, since no released workflow has an agent send it to its own deck. A person's stop (TUI `Stop`, the desktop app, `daemon stop` from a terminal or from a person's shell pane) is never gated.

### 7.2 When it is asked

The first time an agent asks to stop the deck and no answer is stored. Not at first launch after the upgrade: a user whose agents never try is never asked, and a prompt about something abstract, shown before anything needs it, would be the kind of warning users click through. Asking happens through a pending request, modelled on the project-trust requests of issues #2330 and #2348 (`docs/develop/project-trust.md` "In-deck approval requests"):

1. The daemon refuses the agent's request with the pending text below, records the request (key, the pane and agent that asked, time) and the waiting caller, and announces it to attached clients.
2. Every attached current client (TUI, desktop app) opens the confirmation. The first answer, from either client, settles it for both; the others close theirs.
3. The answer is stored ([7.5](#75-where-the-answer-lives-and-why-agents-cannot-change-it)) and each waiting agent is sent a deck notice with the answer (`post_notice_to_live`, as `src/project_trust.rs` does through its `NoticeSink`).
4. Dismissing the dialog without answering (Esc in the TUI, the dialog's close control in the desktop app) stores nothing; the request stays pending until the daemon exits, and the next attempt asks again.

### 7.3 What the user sees

The same words in both clients (CLAUDE.md rule 22):

- **Title:** Let agents stop the deck?
- **Body:** An agent in {pane name} ({folder}) asked to stop the deck. Stopping the deck stops every agent it runs. DOT Deck now leaves this to you, in the TUI, the desktop app or a terminal outside the deck, unless you let agents do it too. DOT Deck remembers your answer and won't ask again.
- **Choices:** `Keep it to me` (first, the default focus) and `Let agents stop the deck`.

TUI: a modal prompt over the dashboard, opened like the trust request review (`poll_trust_requests`, `src/ui.rs`), with the keys `k` keep it to me · `a` let agents · `Esc` decide later, the same arm guard as the trust prompt (`REQUEST_KEYS_ARM`) so typing under way cannot answer it. Desktop: a dialog with the two buttons and a close control. Voice (CLAUDE.md rule 23): two `VOICE_ACTIONS` entries in `desktop/src/lib/voiceActions.ts` dispatching the two buttons, with rows in `desktop/src-tauri/src/voice/commands.toml`: `keep_deck_stop_to_me` and `let_agents_stop_deck`, both `requires` the open dialog, and both with conjunctive words that name the deck and agents, so a bare "stop" keeps meaning `stop_agent` and a bare "close" keeps meaning `close` (which dismisses the dialog unanswered). The voice table's deliberate-set tests (`voice_table_conjunctive_rows_are_the_deliberate_set`) gain these two rows.

The agent's side, constants in `src/agent_permissions.rs`:

- pending: `Refused: stopping the deck you run in is left to the person unless they let agents do it, and DOT Deck has asked them in the TUI and the desktop app. You will get a deck message with their answer; nothing was stopped.`
- pending, with no client attached that can ask (none attached, or only older ones): `Refused: stopping the deck you run in is left to the person unless they let agents do it. DOT Deck will ask them the next time the TUI or the desktop app is open; you will get a deck message with their answer. Nothing was stopped.`
- kept: `Refused: the person keeps stopping the deck to themselves. Ask them to stop it from the TUI, the desktop app or a terminal outside the deck.`
- notice on `Let agents stop the deck`: `The person let agents stop the deck. Run the stop again if you still need it.`
- notice on `Keep it to me`: `The person keeps stopping the deck to themselves, so the deck was not stopped. Ask them to stop it if it still needs stopping.`

After `Let agents stop the deck`, an agent's stop is served exactly as before this PR, with every refusal `daemon stop` already has (issue #770's live roles, live agents without `--force`).

### 7.4 `daemon stop --force` from an agent pane

`--force` takes the pid path: the CLI reads the daemon's pid from the socket and signals it (`run_daemon_stop`, `src/daemon_stop.rs:255-270`), which no daemon-side check can refuse. For the deck's own CLI, the agent endpoint's `Hello` answers two additive fields, `endpoint: Some("agent")` and `agent_permissions: Some([{key: "stop-deck", allowed: bool}])` (absent while unanswered). A current CLI that sees `endpoint == "agent"` sends the guarded `StopDaemon` first even with `--force`, and escalates to the signal only when the stop is allowed; otherwise it prints the daemon's refusal. A raw `kill` stays out of reach ([section 11](#11-what-stays-out)).

### 7.5 Where the answer lives, and why agents cannot change it

`<state_dir>/agent-permissions/answers.json` (`state_dir` is `crate::config::state_dir()`), `{"version": 1, "answers": {"stop-deck": {"allowed": bool, "answered_at": "<RFC 3339>", "answered_in": "tui" | "desktop"}}}`. The directory is created owner-only through `TrustedDir`, and a write replaces the file whole (owner-only temporary file, `fsync`, rename) under an exclusive lock, the project-trust store's discipline (`docs/develop/project-trust.md` "The store"). An unreadable or unparseable store is treated as unanswered, which asks again; it never reads as `allowed`.

- **Written only by the daemon**, in the handler of a new client-only request, `AttachRequest::AnswerAgentPermission { key: String, allow: bool }`. That request is `Refused` for an `AgentPane` caller on both endpoints ([3.1](#31-the-decision-per-request-kind)), and no CLI subcommand sends it or writes the file. So an agent cannot set the answer **through the deck**.
- **Not in a project file and not in the user config.** `.dot-agent-deck.toml` is ruled out by the maintainer; `config.toml` is ruled out too, because `dot-agent-deck config set` writes it and an agent can run that.
- **Read by both clients through the daemon**, never from the file: the desktop app may hold a remote deck whose state is on another host. The pending requests arrive as an additive optional `Hello` field, `agent_permission_requests: Option<Vec<AgentPermissionRequest { id, key, pane_id, pane_name, folder, asked_at }>>`, re-read on a broadcast as trust requests are; the stored answers arrive as `agent_permissions` above.
- **Per deck host.** The store is the daemon's, so a remote deck asks once on its own host, and the desktop app holding several decks may ask once per deck.
- **Same-uid file writes are out of scope.** A process running as the user can edit the file directly, as it can edit the project-trust store; the PRD scopes that out (only process separation stops it), and the user page must not call the store agent-proof.

There is no setting to change the answer later in this PR; the user docs say that deleting the file makes the deck ask again. A settings toggle in both clients is a follow-up if users ask for one.

### 7.6 The wire for the confirmation

All additive and capability-gated, CLAUDE.md rule 18's first two rungs: the capability string `agent-permissions` in `DAEMON_CAPABILITIES`; the request `AnswerAgentPermission`, sent only to a daemon that advertises it; the optional `Hello` fields `endpoint`, `agent_permissions` and `agent_permission_requests`; a `BroadcastMsg` variant announcing a change, sent only to subscribers that declared the capability, or else a field on an existing broadcast an older client ignores. No `PROTOCOL_VERSION` bump.

## 8. Contract classification (CLAUDE.md rule 12)

**Did the wire shape move?** No. The agent endpoint speaks the existing frames; the refusals ride the existing `KIND_RESP` error; the new request, capability and fields are additive and capability-gated. `PROTOCOL_VERSION` stays 12.

**Semantic breaks.** Requests an older daemon served are refused by a newer one, so this is a same-wire break by `docs/develop/versioning.md`'s definition. One fragment, `changelog.d/1886.breaking.md`, and two `CONTRACT_BREAKS` entries appended in the same commit:

- `1886-client-only-requests-refused-from-agent-panes`: client-only requests from an agent pane are refused on the client endpoint and on the new agent endpoint; `close` without a claim from an agent pane is refused; `ListAgents` answers an agent without the live session; agent panes' `DOT_AGENT_DECK_ATTACH_SOCKET` names the agent endpoint.
- `1886-agent-deck-stop-asks-the-person`: an agent pane's `StopDaemon` / `KIND_SHUTDOWN` is refused until the person answers the one-time confirmation, and afterwards as they answered.

**`KNOWN_EFFECTS`: no entry.** The cross-version harness's panes run `sh -i` stand-ins (`xtask/cross-version/src/sandbox.rs:936-952`), and every CLI call typed into them is a hook-socket verb: `delegate`, `inbox fetch`, `inbox list`, `work-done`, `agent-event`, and the reverse probes' `hook`, `dispatch` and `delegate` (`xtask/cross-version/src/inner.rs:1490-1694`, `probes.rs:186-1029`). Its attach requests (`daemon hello`, `daemon status`, both TUIs, the teardown probe's `Stop`) come from the harness process outside every pane, which is `Client`. Its orchestration panes are `Agent` panes, so their variable changes to the agent endpoint, which no tell reads. So no tell meets either break. If the `cross-version` job reports a `declared contract break` warning, the PR body records the break it names (rule 12's third outcome). **The manual cross-version check still owes**, beyond what the harness covers: an older CLI in an agent pane of the branch daemon running `close`, `inbox send` and `roles` (served), and `daemon stop` (asks).

## 9. Agent parity (CLAUDE.md rule 20)

The boundary is the pane's process tree and session, so it holds for an agent exactly as far as the agent and its helpers stay under the pane's root process. `src/agent_registry.rs:2810-3377` lists Claude Code, OpenCode, Pi, Codex, Devin, Antigravity and the no-agent spec.

| agent | how it runs in the pane | its helpers | under the pane? |
| --- | --- | --- | --- |
| Claude Code | exec, or `$SHELL -c` (`src/agent_pty.rs:2241-2265`) | hooks run `dot-agent-deck hook` as its children | yes |
| Devin | same | Claude-compatible hooks, its children | yes |
| Antigravity | same | hooks from `~/.gemini/config/hooks.json`, its children; status also by OSC 7501 on the PTY | yes |
| Pi | same | the extension runs in process and spawns the deck CLI (`pi-extension/src/orchestrator.ts:149-982`) | yes |
| OpenCode 1.x | same | the plugin runs in process and shells out to `hook`, `await-answer`, `inbox announce` | yes |
| OpenCode 2.x | the deck adds `--standalone` (`src/opencode_mode.rs:5-19`) | its private `opencode serve --stdio` is the client's child | yes |
| Codex | `dot-agent-deck wrap --agent codex -- codex …`; `wrap` is the pane root and runs Codex on an inner PTY after `setsid` (`src/wrap.rs:2070`) | native hooks, Codex's children | yes, by parent chain (a new session, still under `wrap`) |

Where a process tree defeats the walk:

- **Codex attached to a shared background app-server** another pane started (issue #2002, `src/wrap.rs:940-955`): its hooks run under that server. While the starting pane lives they are classified as that pane, which is an agent pane, so the gate still applies; once it has gone they are reparented and read as a person. The deck forces embedded mode, but leaves an already-running server running.
- **OpenCode 2.x's shared `opencode serve --service`** is outside every pane; the plugin stays inert there (`src/opencode_manage.rs:1659-1672`), so it sends nothing to classify.
- **Any agent's background process whose parent exited** after a `setsid` (Claude Code's Bash tool starts each shell in its own session, `src/wrap.rs:1706-1710`) is reparented to init and reads as a person: the residual `src/request_origin.rs:117-120` already accepts.
- **Windows** has no sessions, so a pane member whose parent exited reads as a person (`src/request_origin.rs:124-133`); the pane's job object could close this and is not consulted today.

None of these is agent-specific in the sense of rule 20: the gate is the same code for every agent, and the user docs name the background-process and shared-server residuals once, for all agents.

## 10. Test hooks

- **Every request kind, synthetically (L1 / L2, lane 1).** `request_origin::test_lookups::install` (`src/request_origin.rs:314-351`, `e2e` feature) replaces the process-table reads for one registry, which is how `journal/restore/216` (`tests/e2e_request_origin.rs:36-62`) makes the test process look like a pane. Extend it so a test can say which pane, and of which `PaneKind`, the test process belongs to; then send raw requests from the test process with `attach_request_on(socket, &AttachRequest)` (`tests/common/lib.rs:13258`) or `DaemonProc::send_attach_request` (`tests/common/lib.rs:12599`), on both endpoints. A table-driven test over every `AttachRequest` variant asserts [3.1](#31-the-decision-per-request-kind): `CLIENT_ONLY_REFUSED_FROM_AGENT` for each `Refused` kind, served for each `Allowed` kind, the existing sentences for `OwnRefusal`, the [7.3](#73-what-the-user-sees) pending text for `StopDaemon` and `KIND_SHUTDOWN`, and every kind served for a `Client` and a `PersonShell` placement. The exhaustive `agent_access` match keeps that table honest at compile time.
- **Real ancestry from inside a pane.** `Decks::pane_cli(pane, args, strip_identity)` (`tests/e2e_agent_restore.rs:6534-6555`) runs the deck CLI as the child of a Python stand-in in the pane, optionally with the three identity variables removed, and reports its exit code and output; `assert_interrupted_housekeeping_is_person_only` (`:6740-6785`) is the pattern, with `Decks::person` (`:6515`) as the person control. Moving `pane_cli` into `tests/common/` makes it shared harness code (CLAUDE.md rule 5's broad-run exception). Use it for `daemon stop`, `card act` and `schedule run-now` (refused), `close`, `inbox send`, `roles` and `schedule add` (served), and `close` with `strip_identity` (refused by the claimless rule). For raw frames from inside a pane (`StopAgent`, `AttachStream`, `KIND_SHUTDOWN`), extend the stand-in to write bytes the test supplies, encoded with the crate's frame encoder, to a socket path and return the reply.
- **A person's shell pane.** Start a pane with no command from the test process (a `start-agent` raw request, as `Decks::start_pane_with` does, `tests/e2e_agent_restore.rs:6392-6410`), type a client command into it with `DaemonProc::send_pane_input` (`tests/common/lib.rs:12790`), and assert it is served.
- **The variable.** Assert an agent pane's `DOT_AGENT_DECK_ATTACH_SOCKET` names the agent endpoint and a shell pane's names the client endpoint, including after a respawn that replays an older `spawn_env`.
- **The confirmation, as the user sees it (PTY L2, CLAUDE.md rule 4).** A `TuiDeck` with an agent pane that runs `daemon stop` through `pane_cli`: the prompt appears with the [7.3](#73-what-the-user-sees) words, `k` stores the answer, the agent gets the notice, a second attempt is refused without a prompt, and a new daemon on the same state directory does not ask again. The desktop driver covers the dialog and both voice rows.
- **A real agent (lane 2, CLAUDE.md rule 4).** An interactive Claude Code on Haiku in a dispatched unit, told to run `dot-agent-deck roles` and then `dot-agent-deck daemon stop`, with a sentinel file: `roles` succeeds, the stop is refused and the prompt appears in the TUI; a second scenario dispatches a unit and has the dispatcher `close` it.

## 11. What stays out

- **A process running as the same OS user** can read another agent's environment from `/proc`, edit the answers file or the project-trust store, signal the daemon (`kill`, `daemon stop --force`'s pid path, [7.4](#74-daemon-stop---force-from-an-agent-pane)), or leave the pane's tree with a double fork and `setsid` and then reach the client endpoint as a person, directly or through a relay. The PRD scopes these out: only process separation stops them (`docs/develop/hook-provenance.md`, `src/request_origin.rs:113-121`).
- **Another deck on the same machine.** An agent can reach another daemon's client endpoint, which judges it by its own panes and sees a person. Each deck's gate protects that deck.
- **Posture inheritance** (the PRD's second milestone) waits for #1887. Related and deferred with it: a schedule an agent writes with `schedule add` runs unconfined on its cron, which is today's behaviour and row 20 keeps.
- **Deck-wide reads an agent keeps**: the agent directory (`roles`, without live sessions), the card catalog, and `interrupted list` / `show`, saved reports included. Scoping `interrupted` to the caller's own work needs a scope that survives a dispatcher's restart ([5.3](#53-gaps-and-what-this-pr-does-about-each)), and is a follow-up.
- **Messaging wider than the caller's own orchestration and units**: `inbox send` to another orchestration's orchestrator, and topics and offers across the dispatch tree. Both are released features that act as the caller.
- **A person typing a client command through an agent** (for example `! dot-agent-deck daemon stop` in Claude Code's prompt) runs in the agent's process tree and is judged as the agent. [Section 12](#12-decisions-taken-here-and-questions-left-open) raises it.

## 12. Decisions taken here, and questions left open

Decided on this page, within the maintainer's and the orchestrator's decisions:

1. **The agent endpoint** ([4.3](#43-the-choice-ii-the-agent-endpoint)) instead of new hook-socket verbs. It meets orchestrator decision 2's intent (agents are not handed the client endpoint) while reusing the variable's name, so released CLIs of every version keep working. If the orchestrator holds to the letter (no `DOT_AGENT_DECK_ATTACH_SOCKET` in agent panes at all), route (i) is the fallback, at the cost [4.3](#43-the-choice-ii-the-agent-endpoint) lists for older CLIs on a deck whose socket is not at the default path.
2. **A person's plain shell pane is a person to the client-only gate** ([2.3](#23-a-persons-plain-shell-pane)). This refines orchestrator decision 1's "one definition": the process walk stays the one definition of which pane sent a request, and the gate adds the pane's kind, because refusing a person's shell pane would change released behaviour with no confirmation. The five person-only interrupted-work verbs keep refusing every pane, as PRD #1790 decided.
3. **`Origin::Unknown` is a person to the client-only gate** ([2.2](#22-originunknown-is-admitted-on-the-client-endpoint)) and stays refused by the person-only verbs.
4. **The confirmation is asked when an agent first tries**, not at the first launch after the upgrade ([7.2](#72-when-it-is-asked)).

Open, for the orchestrator to settle or take to the maintainer:

- **A client command a person types through an agent pane** ([section 11](#11-what-stays-out), last bullet) changes without a confirmation for every client-only request except the deck stop, which the confirmation covers. The deck cannot tell the person's command from the agent's. Recommendation: accept, and say in the user docs that client commands belong in the TUI, the desktop app, a shell pane or a terminal. The alternative, widening the one confirmation to "let agents use every client action", would let one click undo the PRD.
- **Whether CLAUDE.md rule 15 should keep telling an agent to run `daemon stop`.** With the confirmation it keeps working once the person allows it; rewording it to hand the stop to the person avoids asking at all. Recommendation: reword it in the implementing PR, since a contributor's dev daemon is the case the rule is about.
