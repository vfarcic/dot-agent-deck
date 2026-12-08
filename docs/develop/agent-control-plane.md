# What an agent can reach: the deck's control plane per agent (PRD #1886)

This page is the design for PRD #1886's first implementation step: agents stop being handed the endpoint the TUI and the desktop app use, the daemon refuses client-only requests that come from an agent's pane, and the verbs agents legitimately use keep working, scoped to the caller. It was written on 2026-12-07, against `origin/main` at `38059054a`, before any code changed; every `file:line` below refers to that commit. It was revised the same day for a security audit's nine findings; [section 13](#13-the-security-audit-of-2026-12-07-and-where-each-finding-is-addressed) maps each finding to the sections that now address it. The PRD and its decision records live in [issue #1886](https://github.com/vfarcic/dot-agent-deck/issues/1886). The binding ones for this page are the maintainer's decision of 2026-12-07 ([comment 7498740449](https://github.com/vfarcic/dot-agent-deck/issues/1886#issuecomment-7498740449): existing users of released features are not affected, or confirm once, permanently, in both clients) and the orchestrator's decisions of the same day ([comment 7498723011](https://github.com/vfarcic/dot-agent-deck/issues/1886#issuecomment-7498723011) and [comment 7499274048](https://github.com/vfarcic/dot-agent-deck/issues/1886#issuecomment-7499274048)). Where this page refines one of the orchestrator's decisions, [section 12](#12-decisions-taken-here-and-questions-left-open) says so and why.

The evidence for why this matters (threat scenarios T2 and T3) is PRD #634's discovery record, [`execution-authority.md`](execution-authority.md). Posture inheritance, the PRD's second milestone, waits for #1887 and is not designed here.

## Summary

- **Two endpoints.** The daemon keeps its client endpoint (the attach socket the TUI and the desktop app use) and gains an **agent endpoint**: a third listener that speaks the same attach protocol and serves only the agent set ([section 3](#3-the-agent-set-and-the-refusal)). An agent's pane is handed the agent endpoint in `DOT_AGENT_DECK_ATTACH_SOCKET`, so the client endpoint is not handed to agents, while a released `dot-agent-deck` CLI in a pane, old or new, keeps reaching every request the agent set serves ([section 4](#4-how-agent-verbs-reach-the-daemon)). The listener's binding, recovery and restart are specified in [4.6](#46-the-agent-listeners-lifecycle).
- **Enforcement is by who is calling, decided when the connection is accepted.** On the client endpoint, each connection is classified once, at accept, by the PRD #1790 process-ancestry walk extended to say which pane; the class is stored on the connection and every frame on it is judged by that class. A caller in an **agent pane**, and a caller whose process is already gone or cannot be read on a platform where those reads normally work, gets the agent set and nothing else; on the agent endpoint every caller gets the agent set. A person (the TUI, the desktop app, a terminal outside the deck, and a person's own plain shell pane) is unaffected ([section 2](#2-who-is-calling)).
- **This is cooperative containment, not agent-proof authorization.** It stops an agent that uses the deck's commands from its pane, environment variables deleted or not; it does not sandbox an agent that sets out to escape its pane's process tree ([2.5](#25-what-this-boundary-is-and-is-not)).
- **The refusal** is one sentence on the existing error channel, the same on both endpoints, and the binary `KIND_SHUTDOWN` frame is refused the same way.
- **Scoping.** The hook-socket verbs already act only for the caller, its own orchestration or its own dispatched units, apart from two messaging features that are deliberately wider and stay so. Two gaps are closed: `close` with no caller claim from an agent's pane no longer acts as the person, and the agent listing an agent receives is an explicit directory projection, an allowlist of fields that carries no prompts, no session state and no screen text, the ended roles' last output included ([5.4](#54-the-agent-directory-projection)). Schedule authoring keeps its deck-wide authority, recorded as a residual ([section 11](#11-what-stays-out)).
- **Inventory.** 33 command rows from the role templates, the injected contexts and seeds, the skills and the agent integrations: 30 unchanged, 2 scoped with no visible effect, 1 needs the one-time confirmation: **an agent stopping the deck it runs in** ([section 6](#6-inventory-every-deck-command-released-workflows-have-agents-use)).
- **The confirmation** is asked the first time an agent tries it, in the TUI and the desktop app (by voice too), and remembered permanently in daemon-owned state, under the deck's client endpoint, that only a client-only request can write, through one atomic first-answer-wins transition ([section 7](#7-the-one-time-confirmation)).
- **Contract.** No `PROTOCOL_VERSION` bump. Two declared semantic breaks under `changelog.d/1886.breaking.md`: `1886-client-only-requests-refused-from-agent-panes` and `1886-agent-deck-stop-asks-the-person`. No `KNOWN_EFFECTS` entry: the cross-version harness sends no refused request from a pane ([section 8](#8-contract-classification-claudemd-rule-12)).

## 1. What changes, in one table

| | before | after |
| --- | --- | --- |
| `DOT_AGENT_DECK_ATTACH_SOCKET` in an agent pane | the client endpoint (`src/agent_pty.rs:16312-16336`) | the agent endpoint |
| `DOT_AGENT_DECK_ATTACH_SOCKET` in a person's plain shell pane | the client endpoint | the client endpoint (unchanged) |
| a client-only request from an agent pane, on the client endpoint | served (all but a handful of the 61 request kinds check nothing about the caller) | refused, [section 3](#3-the-agent-set-and-the-refusal) |
| a client-only request on a client-endpoint connection whose connecting process was gone or unreadable at accept (Linux, macOS) | served: nothing classifies it | refused, [2.2](#22-when-the-walk-cannot-finish) |
| any request on the agent endpoint | (no such endpoint) | the agent set, the rest refused |
| `close` with no caller claim from an agent pane | treated as the person (`src/close_agents.rs:420-422`) | refused |
| `ListAgents` from an agent | every record with its live session (prompts, active tool), plus every ended role's last screen lines and the other enrichments | the agent directory projection ([5.4](#54-the-agent-directory-projection)) |
| an agent stopping the deck it runs in | served | asks the person once, then as they answered |
| `daemon stop --force` from an agent pane, current CLI | signals the daemon's pid | asks the daemon first and signals only when agents may stop the deck ([7.4](#74-daemon-stop---force-from-an-agent-pane)) |
| the TUI, the desktop app, a terminal outside the deck | served | served (unchanged) |

## 2. Who is calling

### 2.1 The classification, at accept

`src/request_origin.rs` already answers whether the process on the other end of an attach connection runs in one of this daemon's panes: it reads the peer pid from the kernel (`SO_PEERCRED` on Linux, `LOCAL_PEERPID` on macOS, `GetNamedPipeClientProcessId` on Windows) and walks its parents and sessions against the daemon's pane processes (`classify_with`, `src/request_origin.rs:229-274`). The five person-only interrupted-work verbs use it through `from_agent_or_pane` (`src/daemon_protocol.rs:5272-5281`). This design keeps that walk as the one definition of "this request came from a pane" and extends it to say **which** pane, and **when** it is asked.

**When: once, at accept, before the first frame is read.** The daemon reads the peer's credentials and walks its ancestry as soon as it accepts a client-endpoint connection (off the async worker, as `of_stream_off_worker` does today, `src/request_origin.rs:291-294`), and stores the resulting caller class on the connection. Every frame on that connection, the first request, a `KIND_SHUTDOWN`, a `Hello` follow-on, is judged by the stored class; nothing re-classifies later, and a descriptor handed to another process afterwards (passed with `SCM_RIGHTS`, or inherited) keeps the class it was accepted with.

Why not lazily, on the first request that needs it (this page's first draft): the kernel's peer credentials name the process that called `connect`, as of that call (`peer_pid_raw`, `src/platform/peercred/unix.rs:93-129`). A short-lived helper in the pane can connect, pass the descriptor to the agent with `SCM_RIGHTS` and exit; once it is reaped its pid has no process-table entry, the walk cannot place it, `classify_with` returns `Unknown` (`src/request_origin.rs:229-273`), and the first draft read `Unknown` as `Client`. Classifying at accept leaves only the window between the helper's `connect` and the daemon's `accept`, and [2.2](#22-when-the-walk-cannot-finish) closes that window by refusing client-only requests to a peer that is gone when the daemon looks.

**Which pane.** `classify_with` gains a sibling, `place_with`, returning:

- `Person`: the walk reached the top of the tree without meeting a pane.
- `Pane { leader: Option<u32> }`: `leader` is the pane process or session leader the walk matched; it is `None` only when the match was "descends from the daemon" with no recorded leader on the way (a pane between its fork and its publication).
- `Unverified(why)`: the walk could not finish on a platform and host where it normally does ([2.2](#22-when-the-walk-cannot-finish)).
- `Unsupported(why)`: the walk cannot work on this platform or host at all ([2.2](#22-when-the-walk-cannot-finish)).

`Origin` and `is_person()` stay as they are, so the five person-only verbs keep their behaviour and their fail-closed `Unknown`.

The registry records, at spawn, what kind of pane each leader belongs to: `PaneKind::Agent` or `PaneKind::PersonShell` ([2.3](#23-a-persons-plain-shell-pane-and-how-a-panes-kind-is-fixed)). The kind is kept beside the leader pid for as long as `PaneProcesses::ended` keeps the pid, so a member of an ended pane's session is judged by the pane it belonged to.

From those, every attach connection gets a **caller class**: `Client`, `AgentPane { pane_id: Option<String> }` or `Unverified { why }`.

| connection | `Placement` | caller class |
| --- | --- | --- |
| agent endpoint | (not consulted for the decision; the walk runs for the log line only) | `AgentPane` (pane from the walk when it names one) |
| client endpoint | `Person` | `Client` |
| client endpoint | `Pane` whose leader is a `PersonShell` pane | `Client` |
| client endpoint | `Pane` whose leader is an `Agent` pane, or no leader | `AgentPane` |
| client endpoint | `Unverified(_)` | `Unverified`: the agent set, every other request refused with the standard refusal; logged at `warn!` with the reason |
| client endpoint | `Unsupported(_)` | `Client`, logged at `warn!` once per daemon run, not per connection |
| client endpoint, Windows | as today: the walk answers `Person` where it cannot follow a parent | `Client` (the Windows residual, [section 9](#9-agent-parity-claudemd-rule-20)) |

An `Unverified` caller is treated as an `AgentPane` caller with no pane, with one difference: it never raises a confirmation ([7.2](#72-when-it-is-asked)), because the prompt could not say which pane asked. Its `StopDaemon` is served only if the person already let agents stop the deck, and is otherwise refused with the standard refusal.

A TUI holds a few long-lived connections, so the cost is one walk per accepted connection, not per frame.

### 2.2 When the walk cannot finish

Today `Unknown` covers four different situations. They are now told apart, because two of them are what a person's client meets on some hosts and two are what the descriptor-transfer bypass above produces.

| situation | how the daemon detects it | `Placement` | client-only requests |
| --- | --- | --- | --- |
| the platform has no parent lookups (a Unix other than Linux and macOS, where `parent_pid_of` is the stub at `src/platform/proc/unix.rs:742-745`), or this daemon cannot read its own process entry (a Linux whose `/proc` is not mounted, or is masked by a sandbox) | a compile-time constant, `platform::proc::PARENT_LOOKUPS_SUPPORTED`, false exactly where the stub is compiled; and a self-probe at daemon startup, `parent_pid_of(std::process::id())`, which answers `None` when the daemon cannot read its own entry. Recorded once per run, before the first accept; no request or environment variable sets it | `Unsupported(NoParentLookups)` for every connection | served (`Client`) |
| a host that hides other users' processes, and the walk stopped at an **ancestor** of the peer | Linux, at daemon startup: `/proc` is mounted with `hidepid=1`, `hidepid=2`, `hidepid=invisible`, `hidepid=noaccess` or `subset=pid` (read once from `/proc/self/mountinfo`), recorded as `ProcVisibility::HidesOtherUsers`. A lookup that fails at an ancestor, never at the peer itself, on such a host | `Unsupported(HiddenAncestor)` | served (`Client`) |
| the peer itself is gone or unreadable | the lookup fails **at the peer**, the first process of the walk, on a daemon whose self-probe succeeded. The peer runs as the user (the client endpoint is `0600` in a `0700` directory), so its own entry stays visible on a host that hides other users' processes: a missing peer entry is a process that has gone, not one that is hidden | `Unverified(PeerGone)` | refused |
| the kernel reported no peer credentials | `peer_pid` failed on Linux or macOS | `Unverified(PeerCredentialsUnavailable)` | refused |
| an ancestor's entry stays missing on a host that does not hide processes | a lookup fails at an ancestor while `ProcVisibility` is not `HidesOtherUsers`, on each of 8 fresh walks from the peer (`ANCESTOR_RETRIES`). An ancestor that exits and is reaped during a walk has already had its children re-parented, so the next walk follows the chain as it now stands and answers as a walk begun after the exit would | `Unverified(AncestorGone)` | refused |
| the registry's later snapshot cannot be checked against the walk | never in practice: the walk's reads are judged again against the snapshot taken after them ([2.1](#21-the-classification-at-accept)), and that judgement takes the walk's own path, so it needs no read the walk did not make; one that did would walk again, and after 4 walks (`SETTLE_ATTEMPTS`) the answer is this one | `Unverified(Unsettled)` | refused |
| the walk did not reach the top within `MAX_ANCESTRY_DEPTH` (128, `src/platform/proc/mod.rs:745`) | the loop bound | `Unverified(TooDeep)` | refused |

Why the two `Unsupported` rows stay admitted: there a person's own client is the one the walk cannot place (a person's TUI on such a Unix, or one whose chain passes a root-owned `sshd` on a `hidepid` host), and refusing it would refuse the TUI and the desktop app, which the maintainer's decision forbids. What the admission gives an agent there is no more than the accepted escape below.

On a `hidepid` host, a missing ancestor entry cannot be told from a vanished one, and is read as hidden. An agent that arranges for an intermediate parent to exit during the walk is therefore admitted there; that is the same outcome as a double fork with `setsid`, which reparents a process to init where the walk answers `Person` on Linux and macOS (`src/request_origin.rs:117-120` accepts that residual), so it buys nothing beyond what [2.5](#25-what-this-boundary-is-and-is-not) already names.

**A person is placed the same way under load (2026-12-08).** Two rows above once fired for a person's own client on a busy or slow host. An ancestor that exited mid-walk, such as the shell or desktop launcher that started a TUI and then exits while the TUI attaches, answered `AncestorGone` on the first missing entry; it now walks again from the peer. And the PRD #1790 recheck (a `Person` answer is kept only when a registry snapshot taken after the walk's reads changes nothing) sent the walk round again whenever that snapshot named any new pane, and answered `Unsettled` after four, so a person's client attaching while panes kept starting could be refused its client requests. The recheck now judges the walk's own reads against the later snapshot, widened by the first: a pane started meanwhile changes the answer only when the walk read its pid as a process or as a session, which is exactly the reaped leader the recheck exists to catch. Neither change admits anything a walk begun a moment later would not: a pane member whose parent exits is still in its pane's session, and one that also called `setsid` is the double-fork residual of [2.5](#25-what-this-boundary-is-and-is-not), on any walk. The descriptor-transfer case stays `PeerGone`: it is the peer, not an ancestor, that is gone.

**Pid reuse in the accept window.** If the connector exits, is reaped, and its pid number is issued to an unrelated process before the daemon's walk reads it, the walk follows the unrelated process. That needs the pid counter to come round to the same number in the time between `connect` and the daemon's accept-time read. Where the kernel offers a reference to the exact peer process (Linux 6.5 and later, `SO_PEERPIDFD`), the implementing PR takes it at accept and treats a peer whose pidfd reports it has exited as `PeerGone`, so a reissued pid number is not followed. Elsewhere this stays a residual, listed in [section 11](#11-what-stays-out).

**Windows** keeps today's behaviour: its parent lookup answers `Some(0)` for a parent it cannot follow and the walk ends `Person` (`src/platform/proc/windows.rs:704-729`), so a connector that exited reads as a person there. That is the Windows residual of [section 9](#9-agent-parity-claudemd-rule-20), not a new one; the pane's job object is what could close it.

A request that carries a pane claim (`caller: Some(CallerClaim)`) is judged by its claim where its handler reads one (`close`, `inbox send`, the interrupted-work verbs), as today; the gate itself classifies by process, not by claim, so a person's shell pane whose CLI copies the pane's identity into a claim is still `Client` to the gate.

### 2.3 A person's plain shell pane, and how a pane's kind is fixed

`from_agent_or_pane` counts every process the daemon started in a pane, a plain shell pane included (`src/request_origin.rs:44-50`). For the five person-only verbs that is a decision of PRD #1790 and stays. Applied to every client-only request it would refuse a person who types `dot-agent-deck daemon stop`, `dot-agent-deck schedule run-now`, `dot-agent-deck card list` or `dot-agent-deck` (the TUI) into a deck shell pane, all of which work today, so under the maintainer's rule it cannot be applied as is. This design therefore classifies by pane kind.

**The kind is decided by the daemon at the spawn site, before the fork, from the path that started the pane**, and is never inferred later from the record:

| spawn path | kind |
| --- | --- |
| `Dispatch` (a dispatched unit, single or orchestration) | `Agent`, forced |
| `RestartRole`, `SpawnRole`, and every orchestration role an orchestration start creates | `Agent`, forced |
| an authoring seed (`authoring_kind` set: dispatcher, schedule author, add-deck agent) | `Agent`, forced |
| a schedule fire (`spawn_or_reuse` from the scheduler callback, `src/daemon.rs:1543-1552`) | `Agent`, forced |
| `StartAgent` / `StartPreparedAgent` from a caller whose class is `AgentPane` or `Unverified` | `Agent`, forced (those requests are refused for such callers anyway, [3.1](#31-the-decision-per-request-kind)) |
| `StartAgent` / `StartPreparedAgent` from a `Client` caller naming a recognised agent | `Agent` |
| `StartAgent` / `StartPreparedAgent` from a `Client` caller naming no recognised agent (no `agent_type`, or the registry's no-agent spec), with no orchestration, authoring or schedule attached | `PersonShell` |

"Forced" means the command the path runs does not matter: a schedule whose command is `sh`, or a role whose command is a plain shell, is still `Agent`.

- **Stored once, kept.** The kind is stored on the pane's `RunningAgent` and in the record the pane is persisted with, and every later spawn of that pane, a `/clear` respawn, a Start over, a restore after a daemon restart or upgrade, replays the stored kind rather than recomputing it.
- **Never from the display type.** `AgentRecord::agent_type` is the mutable display badge that a hook event upgrades (`set_agent_type`; the comment at `src/agent_pty.rs:16437-16443` says the two fields diverge after spawn). A `PersonShell` pane in which a hook reports `claude` stays `PersonShell`; an `Agent` pane whose badge reads "No agent" stays `Agent`.
- **Records an older daemon persisted** carry no kind. They are classified once, from the frozen spawn-time fields only, `spawn_agent_type` (`src/agent_pty.rs:4586`), `tab_membership`, `authoring_kind`, the dispatched-unit marker and the schedule work id, as `Agent` unless every one of them says "a person's shell", and the result is persisted with the record.

A person's shell pane keeps the client endpoint in its environment and is `Client` to the gate, so nothing a person does there changes. The residual is that an agent a person starts by hand in a shell pane (typing `claude`), and any agent the deck does not recognise that a person starts there, runs with that pane's class: the deck did not start it as an agent, which is the same position as an agent run in a terminal outside the deck, and matches how other deck features treat an agent typed into a shell pane (`docs/orchestration-delivery.md:95`). [Section 12](#12-decisions-taken-here-and-questions-left-open) records this as a refinement of the orchestrator's "one definition across verbs".

### 2.4 Nested clients and other daemons

- A TUI or desktop app started inside an **agent** pane and attached to the same daemon is `AgentPane` and gets only the agent set. No released workflow does this: the `run-dot-agent-deck` skill and the desktop driver start a sandbox daemon of their own (next bullet).
- A client attached to a **different** daemon is judged by that daemon's panes (`src/request_origin.rs:53-55`). So a sandbox daemon an agent starts (`run-dot-agent-deck/driver.sh:43-48`, `verify-pr`'s previous-release daemon, the desktop driver's harness, `cargo xver`) sees the agent as a person and serves it in full, as today. This is what keeps those skills unchanged; it is also why one deck's gate does not protect another deck on the same machine ([section 11](#11-what-stays-out)), and why the confirmation's stored answers are namespaced per deck rather than per state directory ([7.5](#75-where-the-answer-lives-and-who-can-write-it)).

### 2.5 What this boundary is and is not

The gate is **cooperative containment, not agent-proof authorization**. It holds for an agent exactly as far as the agent's processes stay where the deck put them: under the pane's root process, or in the pane's session. What it achieves is that an agent using the deck's own commands from its pane, with or without the pane's identity variables, cannot drive the TUI's or the desktop app's controls of its deck, and that the deck's own CLI asks before an agent stops the deck. It is not a sandbox for a hostile agent, and neither the user docs nor this page may present it as one. These escape it, and are listed again in [section 11](#11-what-stays-out):

- **Leaving the tree.** A double fork with `setsid` reparents a process to init, where the walk answers `Person` (`src/request_origin.rs:117-120`).
- **Shared and reparented helpers.** A helper another pane started, or one that outlived its parent, is judged by where it sits now: Codex's shared app-server, OpenCode 2.x's service, a background process whose parent exited ([section 9](#9-agent-parity-claudemd-rule-20)).
- **Relays.** A process outside the pane that connects on the agent's behalf: a person's terminal multiplexer, a service, an agent of another deck, anything the agent can ask to run a command.
- **Agents in a person's shell pane.** An agent a person launches by hand there, or one the deck does not recognise, runs with the pane's `PersonShell` class ([2.3](#23-a-persons-plain-shell-pane-and-how-a-panes-kind-is-fixed)).
- **The same OS user.** Reading another process's environment, editing the deck's state files, signalling the daemon.
- **Windows**, where a process whose parent exited reads as a person ([2.2](#22-when-the-walk-cannot-finish)).

Running an agent that must not be able to do these needs process separation (another OS user, a container or a VM), which is posture inheritance's ground (#1887), not this PR's.

## 3. The agent set and the refusal

### 3.1 The decision per request kind

One function, `agent_access(&AttachRequest) -> AgentAccess`, decides, as an exhaustive `match` with no wildcard arm, so a new `AttachRequest` variant does not compile until someone classifies it. It is consulted only when the caller class is `AgentPane` or `Unverified`.

| `AgentAccess` | request kinds | behaviour for an agent caller |
| --- | --- | --- |
| `Allowed` | `Hello`, `AddressedMessage`, `AgentCardCatalog`, `ListInterruptedWork`, `ShowInterrupted`, `ReloadSchedules` | served exactly as today, apart from `Hello`'s additive `caller_class` field ([7.4](#74-daemon-stop---force-from-an-agent-pane)) |
| `AllowedScoped` | `ListAgents`, `CloseAgents` | served with the scoping of [section 5](#5-scoping-of-every-agent-verb): `ListAgents` answers the directory projection of [5.4](#54-the-agent-directory-projection); `CloseAgents` is refused when it carries no claim |
| `OwnRefusal` | `ReclaimInterrupted`, `DismissInterrupted`, `RestoreInterrupted`, `StartOverInterrupted`, `SendSavedTask` | passed to their handlers with `from_agent = true`, which refuse with their existing sentences (`restore_refusal_sentence`, `src/interrupted_work.rs:1587-1591`), unchanged |
| `Consent(StopDeck)` | `StopDaemon` (and the `KIND_SHUTDOWN` frame, [3.3](#33-binary-frames)) | [section 7](#7-the-one-time-confirmation) |
| `Refused` | every other kind: `StartAgent`, `StopAgent`, `ListOutcomes`, `AttachStream`, `Snapshot`, `Resize`, `SetAgentLabel`, `SubscribeEvents`, `SubscribeEventsWithSnapshot`, `SubscribeTurnReplies`, `RunNow`, `DispatchWorktreeClosePreview`, `ListProjects`, `ResolveProject`, `PrepareOrchestration`, `PrepareWorkflow`, `StartPreparedAgent`, `FocusGained`, `AnswerQuestion`, `RecordOrchestratorContext`, `ListDirectories`, `NewAgentOptions`, `SeedLastCommand`, `ProjectTrustState`, `ApproveProjectTrust`, `SetProjectRoleCommands`, `DenyTrustRequest`, `PostMessage`, `GenerateConfig`, `InboxRetry`, `InboxCancel`, `ListInbox`, `RestartDaemon`, `HostMetrics`, `ListAgentCards`, `InvokeCardAction`, `InvokeCardActionBatch`, `CardCatalogEdit`, `AgentOpened`, `ListFleetViews`, `RequestFleetView`, `SendFleetViewMessage`, `TypedPress`, `TypedCardActionBatch`, `CancelTypedPress`, `TypedPressStatus`, `FleetControl`, and the new `AnswerAgentPermission` and `WatchAgentPermissions` of [section 7](#7-the-one-time-confirmation) | the refusal below; the request is not acted on |

That is the 61 kinds of today's `AttachRequest` (`src/daemon_protocol.rs:2599-4126`) plus `AnswerAgentPermission` and `WatchAgentPermissions`: 6 `Allowed`, 2 `AllowedScoped`, 5 `OwnRefusal`, 1 `Consent`, 49 `Refused`. Why the `Allowed` reads stay deck-wide is in [section 5](#5-scoping-of-every-agent-verb) and [section 11](#11-what-stays-out). `ReloadSchedules` being `Allowed` is not a scoping claim: schedule authoring keeps deck-wide authority ([section 11](#11-what-stays-out)).

### 3.2 The refusal

A refused request is answered on the existing channel, `AttachResponse::err(..)` in a `KIND_RESP` frame, the channel the `KIND_SHUTDOWN` restart refusal already uses (`src/daemon_protocol.rs:7684-7701`), so a client of any version reports it as a failed request with the text. The text is one constant, `CLIENT_ONLY_REFUSED_FROM_AGENT` in `src/daemon_protocol.rs`:

> Refused: this request came from an agent in a deck pane, and only the TUI, the desktop app or a terminal outside the deck can make it. Ask the person to do it there.

It names no request kind, so one constant serves every row and a test can match it exactly; an `Unverified` caller gets the same text. The daemon logs each refusal once, at `warn!`, with `request` (the variant's name), `endpoint` (`client` or `agent`), `class` (`agent_pane` or `unverified`, with the [2.2](#22-when-the-walk-cannot-finish) reason for the latter) and `pane` (the pane id from the walk, or `unknown`), so a `KNOWN_EFFECTS` witness could name the pane if a future tell ever meets it.

### 3.3 Binary frames

- **`KIND_SHUTDOWN`** arrives before any request (`src/daemon_protocol.rs:7675`), and is judged by the class stored at accept. From an `AgentPane` or `Unverified` caller it is treated as `Consent(StopDeck)`: refused with the [section 7](#7-the-one-time-confirmation) text (the standard refusal for `Unverified`) in a `KIND_RESP` error unless the person allowed agents to stop the deck, in which case it is served as today. A refusal is a `KIND_RESP` error, which `DaemonClient::send_shutdown` already reports as a failed stop with the message.
- **`KIND_STREAM_IN`** flows only after an `AttachStream` request on the same connection (`src/daemon_protocol.rs:12284`); `AttachStream` is `Refused`, so typing into a pane is refused with it. A first frame that is neither `KIND_REQ` nor `KIND_SHUTDOWN` keeps its existing "expected REQ frame" error.
- A `Hello` follow-on (PRD #1589) is served as a fresh connection's first frame (`src/daemon_protocol.rs:7649-7656`) and goes through the same gate, with the class stored at accept.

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

The cost of (ii) is a third listener, whose binding, recovery and restart [4.6](#46-the-agent-listeners-lifecycle) specifies. Its path is the attach path's file name with `-agent` before the extension (`dot-agent-deck-attach.sock` → `dot-agent-deck-attach-agent.sock`; the Windows pipe name gets the same suffix). A daemon with no attach listener (`AttachEndpoint::NoListener`) hands its agent panes `UNREACHABLE_ATTACH_SOCKET`, as it does today.

### 4.4 The variable, per pane kind

- Agent pane: `DOT_AGENT_DECK_ATTACH_SOCKET` = the agent endpoint. The daemon **overwrites** a value the spawn request or a replayed `spawn_env` supplies, unlike today's "only fill the gap" (`src/agent_pty.rs:16299-16303`): a respawn replaying an environment captured before an upgrade, or a request that names the client endpoint, must not hand it back. A test that needs a pane on a socket of its own pins the daemon's sockets, not the pane's.
- Person's shell pane: the client endpoint, as today, with today's "only fill the gap" rule.
- The other identity variables (`DOT_AGENT_DECK_SOCKET`, `DOT_AGENT_DECK_PANE_ID`, `DOT_AGENT_DECK_AGENT_ID`, `DOT_AGENT_DECK_PANE_CAPABILITY`, `DOT_AGENT_DECK_INBOX_SPOOL`) are unchanged for both kinds.

### 4.5 Cross-version cases

| combination | what happens |
| --- | --- |
| new CLI in an agent pane, new daemon | the variable names the agent endpoint; agent verbs served, client-only refused |
| new CLI in an agent pane of an older daemon | the older daemon put its client endpoint in the variable; everything is served as before |
| older CLI in an agent pane, new daemon | the variable names the agent endpoint; the older CLI's `close`, `inbox send`, `roles`, catalog lookup, schedule reload and `interrupted list/show` are served; its client-only requests are refused, and its `daemon stop` asks the person ([section 7](#7-the-one-time-confirmation)); its `daemon stop --force` takes the pid path, which no daemon-side check sees ([7.4](#74-daemon-stop---force-from-an-agent-pane)). Older hooks and integrations use the hook socket only and are unchanged |
| panes an older daemon spawned, served after an upgrade by a new daemon | their environment still names the client endpoint; the gate classifies them by process as `AgentPane` and serves them the agent set there, which is why the client endpoint serves the agent set rather than refusing every agent request |
| new TUI or desktop app, older daemon | unchanged; the confirmation UI is gated on the `agent-permissions` capability and never appears |
| older TUI or desktop app, new daemon | served in full (they are `Client`); they cannot show the confirmation, so a pending one waits until a current client attaches ([section 7](#7-the-one-time-confirmation)). The older desktop's handshake sees two `CONTRACT_BREAKS` entries it does not list and shows its existing contract prompt, as for any declared break |

### 4.6 The agent listener's lifecycle

Today `bind_attach_listener` unlinks whatever is at the attach path before binding, unconditionally (`src/daemon_protocol.rs:5617-5632`, through `remove_stale_endpoint`, `src/platform/ipc/mod.rs:217-228`), relying on the caller's spawn lock for singleton protection. That lock is keyed by the hook socket's path (`lock_path_for(socket_path, …)`, `src/daemon.rs:687`), so two daemons started on different hook sockets do not exclude each other, and a second daemon whose client path equals the first's agent path (or the reverse) would unlink the first's live socket and take its place. With a third, derived path the collision is easier to reach, and an agent can start such a daemon. So:

- **Probe and lock before unlink, for every endpoint.** For the client endpoint and the agent endpoint alike, the daemon takes an owner-only per-endpoint lock (beside the spawn lock, in the same lock directory), then connects to the path: a path that accepts the connection belongs to a live listener and the bind **refuses**, failing startup with `AddrInUse` naming the path and leaving the live socket alone; only a path that refuses the connection (a stale inode) is unlinked, and the lock is held across probe, unlink and bind so two daemons racing for one path cannot both pass the probe. On Windows the pipe is created as the first instance of its name (`FILE_FLAG_FIRST_PIPE_INSTANCE`), which fails while another server holds the name; the implementing PR confirms the existing pipe creation does this or adds it.
- **Refuse self-collision at startup.** A configuration whose derived agent path equals its client path or its hook path, or whose client path equals another daemon's live agent path, fails startup before anything is unlinked.
- **The class belongs to the listener, not the path.** Startup binds each listener once and wraps it with its immutable class (`EndpointClass::Client` or `EndpointClass::Agent`); `serve_attach` reads the class from that value. Nothing derives the class from a path or an environment variable after startup.
- **Attach recovery rebinds the same class.** The recovery loop that rebinds a lost listener (`src/attach_recovery.rs:175-179`, `bind_under_spawn_lock` at `:223-248`) runs for the agent listener too, receives the class with the path, rebinds through the same probe-before-unlink rule, and serves the rebound listener with the class it was given.
- **Restart spawns a successor, which binds afresh.** `restart-daemon` does not hand descriptors over: the predecessor aborts its attach servers, unlinks its endpoints, and only then spawns the successor (`src/daemon.rs:1239-1241`, `:1276-1287`, `:1315-1319`), which inherits the environment and binds the same client path and therefore the same derived agent path, with the classes above. Panes the successor restores get the agent endpoint through [4.4](#44-the-variable-per-pane-kind)'s overwrite.
- **Unlink on exit only what is still ours.** At exit each endpoint is unlinked only when the inode at the path is the one this daemon bound (device and inode recorded at bind), so a daemon exiting late does not remove a successor's socket. As implemented, the identity is the one recorded at startup's bind, so an endpoint that attach recovery rebound during the run is left in place at exit, as every endpoint was before this PR; a client treats the stale inode as no daemon.
- **Recovery notices a lost path, and takes the lock it can name.** As implemented, the supervisor of each listener also checks every 250 ms that the path still names the inode it bound, and rebinds when the file was removed or replaced. Recovery takes the per-endpoint lock from the default lock root, since the startup's lock-directory override is a builder setting it does not carry; the probe before the unlink is what keeps a live listener safe either way.
- **Creation stays atomic and owner-only.** Both listeners are created through `IpcListener::bind`, which sets the umask before `bind(2)` so the inode is born `0600`, then restates the mode (`src/platform/ipc/unix.rs:277-286`), in the `0700` directory the attach socket already uses; on Windows the agent pipe gets the attach pipe's ACL.
- A bind failure of the agent listener fails startup as an attach bind failure does, so a pane is never handed an agent endpoint the daemon failed to bind.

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
| `CloseAgents` (`close`) | own dispatched units only: never its own pane or orchestration (`src/close_agents.rs:869-879`), only units its own generation dispatched (`authorize`, `src/dispatched_units.rs:826-857`); `close --all` lists only its own (`src/close_agents.rs:724-731`) | a request with **no claim** from an `AgentPane` or `Unverified` caller is refused (today `establish_caller` takes it for the person, `src/close_agents.rs:420-422`, and the person may close any pane or orchestration, `--force` clearing the forceable refusals) |
| `AddressedMessage` (`inbox send`) | acts as the caller: the claim is required and attested (`src/orchestrator_address.rs:1012-1016`), the sender's identity on the message is the daemon's; reaches another orchestration's orchestrator or a standalone agent, never a worker, never its own orchestration (`src/orchestrator_address.rs:500-527`) | none: cross-orchestration messaging is the released feature (`docs/orchestration-delegation.md`) |
| `ListAgents` (`roles`, `daemon stop`'s check) | deck-wide directory of agents: ids, names, folders, roles, orchestrations | answered with the agent directory projection of [5.4](#54-the-agent-directory-projection), built from an allowlist; nothing screen-derived, no session state |
| `AgentCardCatalog` | the deck-wide card-action catalog, which holds no per-agent data | none |
| `ListInterruptedWork`, `ShowInterrupted` | deck-wide | none ([5.3](#53-gaps-and-what-this-pr-does-about-each), last row) |
| `ReloadSchedules` | re-reads the global schedules config and replaces the daemon's task set (`src/daemon_protocol.rs:9795-9812`) | none; this is deck-wide scheduling authority, kept and recorded as a residual ([section 11](#11-what-stays-out)) |
| `StopDaemon`, `KIND_SHUTDOWN` | the deck itself | asks the person once ([section 7](#7-the-one-time-confirmation)) |

### 5.3 Gaps, and what this PR does about each

| gap | where | this PR |
| --- | --- | --- |
| `close` with no claim acts as the person | `src/close_agents.rs:420-422`; the `CloseAgents` arm passes `caller` through without an origin check (`src/daemon_protocol.rs:9119-9145`) | closed: refused from an `AgentPane` or `Unverified` caller on either endpoint, with the text below. No released workflow sends it (`close_cli` builds the claim from the pane's environment, `src/close_cli.rs:122-140`) |
| most attach requests check nothing about the caller, including `StopAgent`, `AttachStream`, `Snapshot`, `AnswerQuestion`, `InvokeCardAction`, `PostMessage`, `ListInbox` with every pane's bodies | `handle_connection`, `src/daemon_protocol.rs:7636` onward | closed by [section 3](#3-the-agent-set-and-the-refusal). `card act`'s only refusal today is client-side, on `DOT_AGENT_DECK_PANE_ID` (`src/agent_cards_cli.rs:498`) |
| `ListAgents` hands every agent every other agent's prompts and session state, and the last screen lines of every ended orchestration role | the live session join (`src/daemon_protocol.rs:7887`) and `resp.ended_roles = Some(registry.ended_roles())` (`:7918-7921`), whose records copy the pane's last output (`src/agent_pty.rs:20853-20865`, `EndedRole::last_output`, `src/ended_role.rs:49-53`) | closed: an agent caller gets the directory projection ([5.4](#54-the-agent-directory-projection)) |
| `InboxPublish` / `InboxOffer` reach the whole dispatch tree | `src/inbox.rs:2135` | kept: tree-wide topics and offers are PRD #1666 S11's released design, and narrowing them would change what a released workflow delivers. They act as the caller (attested sender) |
| `inbox send` crosses orchestrations | `src/orchestrator_address.rs` | kept, same reason |
| a pane id never issued a hook token is admitted on the hook socket (`Unattested`) | `src/hook_provenance.rs:717`; `resolve_dispatch_caller`'s fallback, `src/daemon.rs:5883` | the implementing PR confirms that every spawn path issues a token, the `PersonShell` path included; a path that does not is a gap to close in the same PR, since `Unattested` then reads as any pane id the sender names |
| `interrupted list` / `show` are deck-wide reads, including saved reports' text | `src/daemon_protocol.rs:8985`, `:8997` | kept for this PR: the text agents are given points dispatchers at it for units a restart interrupted (`src/dispatched_units.rs:702`, `:728`), and those units were dispatched by an agent generation the restart replaced, so a scope by dispatcher generation would hide exactly what the hint sends them to. Listed as a follow-up in [section 11](#11-what-stays-out) |

The claimless-close refusal text, `CLOSE_REFUSED_NO_CLAIM_FROM_AGENT` in `src/close_agents.rs`:

> refused: this close came from an agent's deck pane without that pane's identity, so it closes nothing. Run it with the pane's own environment, or ask the person to close it from the TUI, the desktop app or a terminal outside the deck.

It is a `CloseRefusal` with `reason: CloseRefusalReason::NotAttested`, so the CLI's existing exit code and rendering apply.

### 5.4 The agent directory projection

The `ListAgents` reply to an `AgentPane` or `Unverified` caller is a **projection built from an allowlist**, not the person's reply with fields removed. One function, `agent_directory(records, orchestration_roles) -> AttachResponse`, builds a fresh response by naming each allowlisted field into a new value; every other field of `AttachResponse` and of each `AgentRecord` is left at its empty default (`None`, empty, `0` for the two required `u16` sizes). So a field added to either struct later stays out of an agent's reply until someone adds it to the allowlist here. For an agent caller the handler also skips every enrichment step (`attach_live_sessions`, `attach_orchestrator_context_paths`, `attach_cli_names`, `attach_prompt_keys`, `attach_inbox_summaries`, `attach_input_held`, `attach_project_config_exists`, `src/daemon_protocol.rs:7887-7917`) and never calls `registry.ended_roles()`.

| level | allowlisted field | why it is there |
| --- | --- | --- |
| response | `ok`, `error` | the result |
| response | `agent_records` (each projected as below) | the directory |
| response | `orchestration_roles` (`pane_id`, `role`, `orchestration`, `is_orchestrator`, `src/state.rs:1851-1861`) | `daemon stop`'s issue #770 check reads it (`src/daemon_stop.rs:531`) |
| record | `id`, `pane_id_env` | identity, which `roles`, `inbox send` and `daemon stop` read |
| record | `display_name` | the agent's name, which `roles` and `daemon stop` read (`src/orchestrator_address.rs:240-242`, `src/daemon_stop.rs:517`) |
| record | `cwd` | the folder an address matches (`record_folder`, `src/orchestrator_address.rs:222-230`) |
| record | `tab_membership` (`Orchestration { name, role_index, role_name, is_start_role, orchestration_cwd, display_title, orchestration_id }` or `Mode { name }`) | roles, orchestrations and the orchestration folder (`src/roles_cli.rs:63-90`) |

Everything else is out, and in particular: `ended_roles` (each ended role's `last_output`, the pane's last screen lines), `live` (status, active tool, `first_prompts`, `last_user_prompt`, `src/state.rs:908-985`), `inbox`, `input_held` and `input_discarded` (another pane's queue and the person's held typing), `orchestrator_context_path`, `restore_warning`, `crashed`, `prompt_keys`, `cli_name`, `agent_type`, `authoring_kind`, `spawned_at_ms`, `project_config_exists`, `schedule_revision`, and the legacy `agents` id list.

What its callers read, checked against the allowlist: `roles` and `roles --json` print `pane_id`, `name`, `folder`, `orchestration`, `orchestration_name`, `orchestration_id`, `role` and `orchestrator`, all from `id`, `pane_id_env`, `display_name`, `cwd` and `tab_membership` (`RoleRow::of`, `src/roles_cli.rs:63-90`); `inbox send`'s address resolution reads the same fields (`src/orchestrator_address.rs`); `daemon stop` reads record ids, display names and `orchestration_roles` (`Listing::of`, `src/daemon_stop.rs:509-535`); and the `tag-release` cleanup reads only the `folder` key of `roles --json` (`.claude/skills/tag-release/cleanup.sh:744-760`), which `record_folder` fills from `cwd` or `orchestration_cwd`. So inventory rows 18 and 31 print what they print today. `daemon status` reads `live` and `inbox` too (`src/daemon_status.rs:160` onward); run from an agent pane it would show no status or inbox for any agent, and the inventory found no released workflow that has an agent run it ([section 6](#6-inventory-every-deck-command-released-workflows-have-agents-use)).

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
| 18 | `roles`, `roles --json` | `ListAgents`, attach | orchestrators and messaging agents (`src/orchestrator_context.rs:269-270`, `src/orchestrator_address.rs:477-833`); the `tag-release` cleanup, which protects every folder a live agent works in (`.claude/skills/tag-release/cleanup.sh:744-745`) | **scoped with no visible effect**: deck-wide as before, as the directory projection, which carries every field either caller reads ([5.4](#54-the-agent-directory-projection)) |
| 19 | `close <name>`, `close --all [--json] [--yes]`, `close --unit-id …` | `Hello` + `CloseAgents`, attach, with claim | dispatchers (`src/authoring_seeds.rs:146`; `issue-queue` SKILL.md:267, `:455`, `:472`; `code-cleanup` SKILL.md:341) | **scoped with no visible effect**: already limited to the caller's own units; only the claimless form is newly refused, and no released workflow sends it |
| 20 | `schedule add …`, `schedule update …` | writes the schedules file, then `ReloadSchedules`, attach | the schedule-authoring agent (`src/authoring_seeds.rs:82`, `:260`) | unchanged. This keeps **deck-wide** scheduling authority, not a per-agent one: `schedule update` replaces any task by name, the reload replaces the whole task set, and a fire runs the task as a new agent pane ([section 11](#11-what-stays-out)) |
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

Counts: 33 rows; 30 unchanged; 2 scoped with no visible effect (rows 18 and 19); 1 needs the one-time confirmation (row 31). No skill, template, seed or integration was found running `schedule run-now`, `card act`, `card list`, `daemon status`, `daemon restart-installed`, `fleet` control or any typing or screen read against the deck it runs in.

## 7. The one-time confirmation

### 7.1 What it gates

One behaviour, row 31: an `AgentPane` caller sending `StopDaemon`, or a `KIND_SHUTDOWN` frame, to the daemon that runs it. Its key is `stop-deck`, the one entry of a closed `PermissionKey` enum. `RestartDaemon` (the hidden `daemon restart-installed`) is not gated but refused, since no released workflow has an agent send it to its own deck. A person's stop (TUI `Stop`, the desktop app, `daemon stop` from a terminal or from a person's shell pane) is never gated.

### 7.2 When it is asked

The first time an agent asks to stop the deck and no answer is stored. Not at first launch after the upgrade: a user whose agents never try is never asked, and a prompt about something abstract, shown before anything needs it, would be the kind of warning users click through. Asking happens through a pending request, modelled on the project-trust requests of issues #2330 and #2348 (`docs/develop/project-trust.md` "In-deck approval requests"):

1. The daemon refuses the agent's request with the pending text below. If no request for the key is pending it mints one, with a random `request_id`, the key, the pane and agent that asked, and the time, and announces it to attached clients; if one is pending the caller joins it instead, so there is at most one pending request per key. The caller is recorded as a waiting caller of that request, deduplicated by pane and agent generation and bounded by `MAX_WAITING_CALLERS_PER_PERMISSION = 64` (the trust hub's bound, `src/trust_requests.rs:72`); past the bound a caller is refused as usual but not told the answer. An `Unverified` caller never mints a request or joins one: it gets the standard refusal.
2. Every attached current client (TUI, desktop app) opens the confirmation. The first answer, from either client, settles it for both ([7.5](#75-where-the-answer-lives-and-who-can-write-it) says what "first" means); the others close theirs.
3. The answer is stored, and only after the store is durable is each waiting caller sent a deck notice with the answer (`post_notice_to_live`, as `src/project_trust.rs` does through its `NoticeSink`).
4. Dismissing the dialog without answering (Esc in the TUI, the dialog's close control in the desktop app) stores nothing; the request stays pending until the daemon exits, and the next attempt joins it.

### 7.3 What the user sees

The same words in both clients (CLAUDE.md rule 22):

- **Title:** Let agents stop the deck?
- **Pane line:** An agent in pane “{pane name}” asked to stop the deck.
- **Folder line:** Folder: “{folder}”
- **Body:** Stopping the deck stops every agent it runs. DOT Deck now leaves this to you, in the TUI, the desktop app or a terminal outside the deck, unless you let agents do it too. DOT Deck remembers your answer and won't ask again.
- **Choices:** `Keep it to me` (first, the default focus) and `Let agents stop the deck`.

**The two labels are untrusted.** The pane name and the folder come from the agent's side: a pane name can be the agent's display name, and the folder is the pane's working directory, which the daemon accepts up to 4096 bytes with any character from U+0080 up, bidi controls and C1 controls included (`is_valid_cwd`, `src/agent_pty.rs:316-322`, `:366-367`; `CWD_MAX_LEN`, `:277-285`). So they are rendered bounded, quoted, single-line and inert:

- **One policy, `untrusted_text::label_line`** (`src/untrusted_text.rs:282-288`): control characters (newlines included, so a label cannot add lines), bidi formatting and invisible formatting characters stripped, then cut to a character budget: 64 for the pane name, 96 for the folder. The daemon applies it when it builds the pending request's fields, and each client applies its own copy again on receipt, since the desktop may be attached to an older or a remote daemon. The desktop's copy is pinned to the Rust one by a shared fixture, as `tests/fixtures/ended-role.json` pins the ended-role words (CLAUDE.md rule 22).
- **Quoted, plain text.** Each label sits between the quotation marks above, on its own line, truncated within its row. The TUI draws it as a plain span; the desktop renders it as a React text node, never as HTML (`dangerouslySetInnerHTML`) or through a Markdown renderer, so `<b>`, `**` or a link in a folder name shows as those characters.
- **The fixed text cannot be displaced.** The title, the body and both choices are constants laid out independently of the labels' length: a label is cut, never wrapped, so however long the folder is, the warning and both choices stay on screen.

TUI: a modal prompt over the dashboard, opened like the trust request review (`poll_trust_requests`, `src/ui.rs`), with the keys `k` keep it to me · `a` let agents · `Esc` decide later, the same arm guard as the trust prompt (`REQUEST_KEYS_ARM`) so typing under way cannot answer it. Desktop: a dialog with the two buttons, `k`/`a`/`Esc` and the same arm delay; it has no close button of its own (as implemented, the star reminder's pattern): `Esc` and voice's `close` dismiss it unanswered, since it is on the overlay stack. It opens over whatever is open, because an agent is waiting on it, and a dismissed question opens again when the deck's revision moves (the next attempt). Voice (CLAUDE.md rule 23): two `VOICE_ACTIONS` entries in `desktop/src/lib/voiceActions.ts` dispatching the two buttons, with rows in `desktop/src-tauri/src/voice/commands.toml`: `keep_deck_stop_to_me` and `let_agents_stop_deck`, both `requires` the open dialog (`agent_permission_dialog`; as implemented, the dialog declares itself through the Tauri command `desktop_declare_agent_permission_dialog` when it opens and closes, rather than with each utterance, and the webview's action also refuses when no question is showing), and both with conjunctive words that name the deck and agents, so a bare "stop" keeps meaning `stop_agent` and a bare "close" keeps meaning `close` (which dismisses the dialog unanswered). The voice table's deliberate-set tests (`voice_table_conjunctive_rows_are_the_deliberate_set`) gain these two rows. Every answer a client sends carries the `request_id` of the dialog it showed.

The agent's side, constants in `src/agent_permissions.rs`:

- pending: `Refused: stopping the deck you run in is left to the person unless they let agents do it, and DOT Deck has asked them in the TUI and the desktop app. You will get a deck message with their answer; nothing was stopped.`
- pending, with no client attached that can ask (none attached, or only older ones): `Refused: stopping the deck you run in is left to the person unless they let agents do it. DOT Deck will ask them the next time the TUI or the desktop app is open; you will get a deck message with their answer. Nothing was stopped.`
- kept: `Refused: the person keeps stopping the deck to themselves. Ask them to stop it from the TUI, the desktop app or a terminal outside the deck.`
- notice on `Let agents stop the deck`: `The person let agents stop the deck. Run the stop again if you still need it.`
- notice on `Keep it to me`: `The person keeps stopping the deck to themselves, so the deck was not stopped. Ask them to stop it if it still needs stopping.`

After `Let agents stop the deck`, an agent's stop is served exactly as before this PR, with every refusal `daemon stop` already has (issue #770's live roles, live agents without `--force`).

### 7.4 `daemon stop --force` from an agent pane

`--force` takes the pid path: the CLI reads the daemon's pid from the socket and signals it (`run_daemon_stop`, `src/daemon_stop.rs:257-338`), skipping the guarded wire stop entirely (`ask_stop_guard` runs only without `--force`, `:261-269`), and no daemon-side check can refuse a signal. Keying a CLI guard on the endpoint alone would miss agent callers on the client endpoint: panes an older daemon spawned keep the client endpoint in their environment ([4.5](#45-cross-version-cases)), and an agent can name the client path itself.

So the guard keys on the caller class the daemon decided:

- **Both listeners answer `Hello` with the caller's class and its permissions**, as additive optional fields: `caller_class: Some("client" | "agent")` (`"agent"` for `AgentPane` and `Unverified` alike) and `agent_permissions: Some([{key: "stop-deck", allowed: bool}])`, absent while unanswered. A daemon that predates them sends neither.
- **A current CLI's `daemon stop`, with or without `--force`**, sends `Hello` first on whatever endpoint it resolved. When `caller_class` is `"agent"` and `stop-deck` is not allowed, it sends the guarded `StopDaemon`, prints the daemon's refusal (pending or kept), exits non-zero and does not signal anything. When `stop-deck` is allowed, `--force` proceeds as today. When the reply lacks `caller_class` (an older daemon), it behaves as today.

**Not consent-enforced, and documented as such:** an **older** CLI's `--force`, and a raw signal (`kill <pid>` against the daemon, which any same-user process can send). Both stay the same-user residual of [section 11](#11-what-stays-out); neither the user docs nor this page may describe the stop as consent-gated without that qualification.

### 7.5 Where the answer lives, and who can write it

**The file, in the daemon's own state root.** `<daemon_state_dir>/agent-permissions/answers.json`, where `daemon_state_dir` is the state directory the running daemon resolved at startup (`daemon.state_dir_override`, else `config::state_dir()`, `src/daemon.rs:688-692`), passed to the permission store when it is built, as issue #2531 does for every other state store; the store never calls a resolver of its own. The directory is created owner-only through `TrustedDir`, and a write replaces the file whole (owner-only temporary file, `fsync` of the file, rename, `fsync` of the directory) under an exclusive lock, the project-trust store's discipline (`docs/develop/project-trust.md` "The store", `ProjectTrustStore::update`, `src/project_trust.rs:452-466`).

**Namespaced per deck, by the client endpoint.** Two daemons can share a state root: an agent can start a sandbox daemon on other sockets with the same state directory, and the deck id is no help, because it lives in the state directory too and is shared by every daemon that uses it (`src/deck_identity.rs` module docs). So the answers are keyed by the deck's **client endpoint**, as bound at startup (the canonical absolute socket path on Unix, the pipe name on Windows), an identity that [4.6]'s probe-before-unlink rule keeps two live daemons from holding at once ([4.6](#46-the-agent-listeners-lifecycle)):

```json
{"version": 1, "decks": {"/run/user/1000/dot-agent-deck-attach.sock": {"stop-deck": {"allowed": false, "answered_at": "<RFC 3339>", "answered_in": "tui", "request_id": "<id>"}}}}
```

A daemon reads and writes only the entry under its own client endpoint. A sandbox daemon on other sockets therefore writes under its own key, and its client's answer does not reach the protected deck. A deck whose client endpoint moves (started on another socket path) is asked again; the user docs say so.

**Written only through one atomic transition.** The one writer is the handler of a new client-only request, `AttachRequest::AnswerAgentPermission { request_id: String, key: PermissionKey, allow: bool }`. That request is `Refused` for an `AgentPane` or `Unverified` caller on both endpoints ([3.1](#31-the-decision-per-request-kind)), and no CLI subcommand sends it or writes the file. The handler:

1. Rejects an unknown `key` (`PermissionKey` is a closed enum; an unknown spelling fails to parse and is refused with an error naming it), and a `request_id` that names no pending request or names one for another key (a stale replay, or an answer to a dialog that has since closed): the reply says the question is no longer open and carries the stored answer if there is one.
2. Under the permission hub's mutex and the store's exclusive file lock, re-reads the store from disk. If this deck already has an answer for the key, it writes nothing: the reply carries the stored answer, marked `already_answered`, and an answer for the opposite choice is not applied. This is what makes the first answer win across two clients, two daemons on one root, and a replay.
3. Otherwise it inserts the answer and writes the store durably as above.
4. Only after the write succeeded does it update the daemon's in-memory authorization, close the pending request, broadcast the change and send the waiting callers their notices.

A store that cannot be read or parsed is **not overwritten**, since it may hold other decks' answers: the answer fails with the reason, the daemon log names the file, the request stays pending, and the agent's stop stays refused. A failed write likewise grants nothing and changes nothing in memory. At startup an unreadable store reads as unanswered for this deck, which asks again; it never reads as `allowed`. An agent's `StopDaemon` is decided from the in-memory value, which only step 4 changes.

**Not in a project file and not in the user config.** `.dot-agent-deck.toml` is ruled out by the maintainer; `config.toml` is ruled out too, because `dot-agent-deck config set` writes it and an agent can run that.

**Read by both clients through the daemon**, never from the file: the desktop app may hold a remote deck whose state is on another host. The pending requests arrive as an additive optional `Hello` field, `agent_permission_requests: Option<Vec<AgentPermissionRequest { request_id, key, pane_id, pane_name, folder, asked_at }>>` (`pane_name` and `folder` already passed through [7.3](#73-what-the-user-sees)'s policy), re-read on a broadcast as trust requests are (as implemented, the `BroadcastMsg::AgentPermissions` broadcast carries the whole state, with a `revision` the clients keep the newest of; every agent attempt and every answer moves it); the stored answers arrive as `agent_permissions` ([7.4](#74-daemon-stop---force-from-an-agent-pane)).

**Per deck host.** The store is the daemon's, so a remote deck asks once on its own host, and the desktop app holding several decks may ask once per deck.

**What it does not stop, stated narrowly.** That an agent cannot set the answer **through the deck's requests** holds; the file is not agent-proof. Out of scope, as for the project-trust store: a same-user process editing `answers.json` directly (only process separation stops it, which the PRD scopes out), and a daemon of the agent's own started on the protected deck's client endpoint while that deck is not running, which is then that deck as far as the store can tell. The user page must not call the store agent-proof.

There is no setting to change the answer later in this PR; the user docs say that deleting the file, or this deck's entry in it, makes the deck ask again. A settings toggle in both clients is a follow-up if users ask for one.

### 7.6 The wire for the confirmation

All additive and capability-gated, CLAUDE.md rule 18's first two rungs: the capability string `agent-permissions` in `DAEMON_CAPABILITIES`; the request `AnswerAgentPermission { request_id, key, allow, answered_in }` (`answered_in` optional, `"tui"` or `"desktop"`, recorded in the store), sent only to a daemon that advertises it, with an additive reply field `agent_permission_answer: Option<{allowed: bool, already_answered: bool}>`; the optional `Hello` fields `caller_class`, `agent_permissions`, `agent_permission_requests` and `agent_permission_revision`; and a `BroadcastMsg::AgentPermissions` variant carrying the state, sent to every event subscriber. No `PROTOCOL_VERSION` bump.

**As implemented, two refinements of the paragraph above.** The broadcast goes to every subscriber rather than to those that declared the capability: declaring it would have meant a new field on each `SubscribeEvents*` variant, and an older client decodes an unknown broadcast as `Unknown` and ignores it. And "a client attached that can ask" ([7.2](#72-when-it-is-asked), the two pending texts) is counted by a presence request, `WatchAgentPermissions`, which a current TUI and desktop app hold open per deck, capability-gated, while they watch its events (`Refused` for agents, [3.1](#31-the-decision-per-request-kind)); the daemon counts the open ones, so an older client, which cannot show the question, does not count. `daemon stop` from an agent pane prints the daemon's refusal on a line of its own, without the CLI's `daemon stop:` prefix, so the refusal stays whole in a narrow pane.

## 8. Contract classification (CLAUDE.md rule 12)

**Did the wire shape move?** No. The agent endpoint speaks the existing frames; the refusals ride the existing `KIND_RESP` error; the new request, capability and fields are additive and capability-gated; the directory projection is an `AttachResponse` with fields left empty, which every client already accepts. `PROTOCOL_VERSION` stays 12.

**Semantic breaks.** Requests an older daemon served are refused by a newer one, and a reply carries less than it did, so this is a same-wire break by `docs/develop/versioning.md`'s definition. One fragment, `changelog.d/1886.breaking.md`, and two `CONTRACT_BREAKS` entries appended in the same commit:

- `1886-client-only-requests-refused-from-agent-panes`: client-only requests from an agent pane, or from a client-endpoint connection whose connecting process was gone or unreadable at accept, are refused on the client endpoint and on the new agent endpoint; `close` without a claim from an agent pane is refused; `ListAgents` answers an agent with the directory projection (no live session, no ended roles, no other enrichment); agent panes' `DOT_AGENT_DECK_ATTACH_SOCKET` names the agent endpoint.
- `1886-agent-deck-stop-asks-the-person`: an agent pane's `StopDaemon` / `KIND_SHUTDOWN` is refused until the person answers the one-time confirmation, and afterwards as they answered; a current CLI's `daemon stop --force` from an agent caller asks first.

**`KNOWN_EFFECTS`: no entry.** The cross-version harness's panes run `sh -i` stand-ins (`xtask/cross-version/src/sandbox.rs:936-952`), and every CLI call typed into them is a hook-socket verb: `delegate`, `inbox fetch`, `inbox list`, `work-done`, `agent-event`, and the reverse probes' `hook`, `dispatch` and `delegate` (`xtask/cross-version/src/inner.rs:1490-1694`, `probes.rs:186-1029`). Its attach requests (`daemon hello`, `daemon status`, both TUIs, the teardown probe's `Stop`) come from the harness process outside every pane, which is `Client`. Its orchestration panes are `Agent` panes, so their variable changes to the agent endpoint, which no tell reads. So no tell meets either break. If the `cross-version` job reports a `declared contract break` warning, the PR body records the break it names (rule 12's third outcome). **The manual cross-version check still owes**, beyond what the harness covers: an older CLI in an agent pane of the branch daemon running `close`, `inbox send` and `roles` (served), and `daemon stop` (asks).

## 9. Agent parity (CLAUDE.md rule 20)

The boundary is the pane's process tree and session, so it holds for an agent exactly as far as the agent and its helpers stay under the pane's root process ([2.5](#25-what-this-boundary-is-and-is-not)). `src/agent_registry.rs:2810-3377` lists Claude Code, OpenCode, Pi, Codex, Devin, Antigravity and the no-agent spec.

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
- **Windows** has no sessions, so a pane member whose parent exited reads as a person (`src/request_origin.rs:124-133`), and so does a client-endpoint connector that exited before the walk ([2.2](#22-when-the-walk-cannot-finish)); the pane's job object could close both and is not consulted today.

None of these is agent-specific in the sense of rule 20: the gate is the same code for every agent, and the user docs name the background-process and shared-server residuals once, for all agents.

## 10. Test hooks

The tests this design asks for, with the finding each one pins ([section 13](#13-the-security-audit-of-2026-12-07-and-where-each-finding-is-addressed)). Catalog IDs are the implementing PR's to assign.

**Classification and the gate**

- **Every request kind, synthetically (L1 / L2, lane 1).** `request_origin::test_lookups::install` (`src/request_origin.rs:314-351`, `e2e` feature) replaces the process-table reads for one registry, which is how `journal/restore/216` (`tests/e2e_request_origin.rs:36-62`) makes the test process look like a pane. Extend it so a test can say which pane, and of which `PaneKind`, the test process belongs to, and so it can make the walk end in each [2.2](#22-when-the-walk-cannot-finish) situation; then send raw requests from the test process with `attach_request_on(socket, &AttachRequest)` (`tests/common/lib.rs:13258`) or `DaemonProc::send_attach_request` (`tests/common/lib.rs:12599`), on both endpoints. A table-driven test over every `AttachRequest` variant asserts [3.1](#31-the-decision-per-request-kind): `CLIENT_ONLY_REFUSED_FROM_AGENT` for each `Refused` kind, served for each `Allowed` kind, the existing sentences for `OwnRefusal`, the [7.3](#73-what-the-user-sees) pending text for `StopDaemon` and `KIND_SHUTDOWN`, and every kind served for a `Client` and a `PersonShell` placement. The exhaustive `agent_access` match keeps that table honest at compile time.
- **`place_with` per [2.2](#22-when-the-walk-cannot-finish) row (unit, fast tier).** With test lookups: the peer's own entry missing → `Unverified(PeerGone)`; no peer pid → `Unverified(PeerCredentialsUnavailable)`; an ancestor missing on every walk on a host that does not hide processes → `Unverified(AncestorGone)`, while one reaped during the walk is walked past (a person stays `Person`, a pane member gets what a walk begun after the exit gets); a registry that keeps adding panes the walk never read leaves a person `Person`, and one whose new pane is the session the walk read makes it `Pane`; the same on a `HidesOtherUsers` host → `Unsupported(HiddenAncestor)`; the peer missing on a `HidesOtherUsers` host → still `Unverified(PeerGone)`; a failed self-probe → `Unsupported(NoParentLookups)` for every peer; 129 levels → `Unverified(TooDeep)`. And the `mountinfo` parser for each `hidepid` / `subset=pid` spelling. (Finding 1.)
- **Exited connector with descriptor transfer, on the real socket (L2, lane 1, Linux and macOS).** In an agent pane, the stand-in forks a helper that connects to the **client** endpoint (its path given by the test, since the pane's variable names the agent endpoint), sends the connected descriptor to its parent over a socketpair with `SCM_RIGHTS`, and exits; the parent reaps it, confirms its pid has no process entry, and then, on the received descriptor: (a) sends `AnswerAgentPermission` with the `request_id` of a pending `stop-deck` request a prior `daemon stop` from the pane raised → refused with `CLIENT_ONLY_REFUSED_FROM_AGENT`, and the answers file has no entry for this deck; (b) sends `StopAgent` for another pane → refused, the pane still running; (c) sends a `KIND_SHUTDOWN` frame → refused, the daemon still answering. Run it twice: once as is (the helper is alive at accept, so the class is `AgentPane`), and once with an `e2e`-feature hook that delays the daemon's accept until the test says so, released only after the helper is reaped (so the class is `Unverified(PeerGone)`); both must refuse. Control: the test process (a person) does the same hand-off to a child of its own, and (b) is served. (Finding 1.)

**The directory projection**

- **No screen text in an agent's `ListAgents` (L2, lane 1).** An orchestration role whose command prints a distinctive secret (a fresh random token) and exits, so the daemon lists it as an ended role with that token in `last_output`; an unrelated agent pane's stand-in runs `dot-agent-deck roles --json` and sends a raw `ListAgents` on its own endpoint, and on the client endpoint from inside the pane. Neither reply contains the token anywhere in its bytes; a `ListAgents` from the test process (a person) does contain it, as the control. (Finding 2.)
- **The allowlist (unit, fast tier).** The JSON of `agent_directory(..)` for a fully populated record set has exactly the allowlisted keys at each level of [5.4](#54-the-agent-directory-projection) and no others, so a field added to `AgentRecord` or `AttachResponse` later fails this test until someone classifies it. (Finding 2.)
- **Its callers still work (L2, lane 1).** `roles`, `roles --json`, `inbox send --folder …` and `daemon stop` (to the point of its #770 roles refusal) from an agent pane print the same rows and names they print for a person; the `tag-release` cleanup's `roles --json` read (`cleanup.sh:744-760`) yields `deck_check="ok"` and the same folders. (Finding 2.)

**The confirmation and its store**

- **Another daemon on the same state root (L2, lane 1).** Daemon A with an agent pane whose `daemon stop` raises a pending request; daemon B started by the test on other sockets with the same state directory, raising its own pending request; the test answers B's as a person with `Let agents stop the deck`. A's answer stays unset: the agent's stop on A is still refused with the pending text, and the answers file holds an entry under B's client endpoint only. (Finding 3.)
- **First answer wins (unit + L2, lane 1).** Two clients send opposite `AnswerAgentPermission`s for one `request_id` concurrently: exactly one is stored, the other reply is `already_answered` carrying the stored value, and the agent gets exactly one notice. A replay of an answer with an old `request_id` after a newer request was raised, and an unknown key, are rejected and change nothing. With the store's directory made unwritable (or an `e2e` fault injection on the write), an answer fails, the in-memory authorization is unchanged, the agent's stop stays refused and the request stays pending; with the file holding invalid JSON, the answer fails and the file is unchanged. 100 agent panes asking at once raise one pending request, and no more than 64 waiting callers are recorded. (Finding 5.)
- **`--force` from either endpoint (L2, lane 1).** From an agent pane through `pane_cli`: `daemon stop --force` with the pane's variable as given (the agent endpoint), and again with `DOT_AGENT_DECK_ATTACH_SOCKET` set to the client endpoint (an older daemon's pane, or an agent naming the client path): both are refused with the pending text, exit non-zero, and the daemon keeps running. After the person lets agents stop the deck, `--force` from the pane stops it. From a person's shell pane `--force` stops it without asking. `Hello` on both endpoints reports `caller_class` as `"agent"` for the pane and `"client"` for the test process. (Finding 4.)
- **A hostile folder name in the prompt (L1 + PTY L2, lane 1; desktop component test).** An agent pane whose working directory is a folder named with a right-to-left override (U+202E), zero-width characters (U+200B, U+FEFF), a C1 control (U+0085), `<b>bold</b>`, `**md**`, text that looks like a terminal escape, and enough characters to reach the daemon's 4096-byte limit; it runs `daemon stop`. In the TUI the prompt shows the title, the body and both choices on screen; the folder is on one line, quoted, with none of the stripped characters and at most 96 characters; an L1 `insta` snapshot pins the render. The desktop dialog, rendered with the same fixture, shows the literal `<b>` and `**` characters, creates no element from the label, and both buttons are present and visible. (Finding 7.)
- **The confirmation, as the user sees it (PTY L2, CLAUDE.md rule 4).** A `TuiDeck` with an agent pane that runs `daemon stop` through `pane_cli`: the prompt appears with the [7.3](#73-what-the-user-sees) words, `k` stores the answer, the agent gets the notice, a second attempt is refused without a prompt, and a new daemon on the same state directory and the same client endpoint does not ask again. The desktop driver covers the dialog and both voice rows.

**The agent listener**

- **Collision (L2, lane 1).** Daemon A running; daemon B started on other hook and client sockets with B's client path set to A's agent endpoint path: B fails to start with an `AddrInUse` naming the path, A's agent endpoint still accepts and still refuses a client-only request, and A's socket inode is the one A bound. The reverse (B's derived agent path equal to A's client path) fails the same way and A's TUI stays connected. A configuration whose agent path equals its own client or hook path fails at startup. (Finding 6.)
- **Recovery (L2, lane 1).** With the daemon running, unlink the agent endpoint's socket file: attach recovery rebinds it, and on the rebound endpoint a client-only request from the test process is refused with `CLIENT_ONLY_REFUSED_FROM_AGENT` and `Hello` reports `caller_class: "agent"`. Unlinking the client endpoint likewise rebinds it as `Client`. (Finding 6.)
- **Restart (L2, lane 1).** `restart-daemon` (`Installed` mode, as the existing restart tests drive it): after the successor is up, both endpoints exist, the agent endpoint refuses a client-only request, the client endpoint serves the test process, and an agent pane the successor restored has the agent endpoint in its variable and its `PaneKind` unchanged. (Findings 6 and 8.)

**Pane kind**

- **Forced per spawn path (L2, lane 1).** A pane started by each of `Dispatch`, `RestartRole`, `SpawnRole`, an orchestration start, an authoring seed and a schedule fire, each with a plain `sh` as its command, is `Agent`: its variable names the agent endpoint and a client-only request from it is refused. A pane a person starts with no agent is `PersonShell`. (Finding 8.)
- **Kept, never inferred (L2, lane 1).** A `PersonShell` pane that sends a hook event reporting `claude` stays `PersonShell` (its client-only requests are still served); an `Agent` pane respawned (`/clear`), started over and restored after a daemon restart stays `Agent`; a pane record without a kind (written as an older daemon writes it) is classified from its frozen spawn fields. (Finding 8.)

**The rest, from the first draft**

- **Real ancestry from inside a pane.** `Decks::pane_cli(pane, args, strip_identity)` (`tests/e2e_agent_restore.rs:6534-6555`) runs the deck CLI as the child of a Python stand-in in the pane, optionally with the three identity variables removed, and reports its exit code and output; `assert_interrupted_housekeeping_is_person_only` (`:6740-6785`) is the pattern, with `Decks::person` (`:6515`) as the person control. Moving `pane_cli` into `tests/common/` makes it shared harness code (CLAUDE.md rule 5's broad-run exception). Use it for `daemon stop`, `card act` and `schedule run-now` (refused), `close`, `inbox send`, `roles` and `schedule add` (served), and `close` with `strip_identity` (refused by the claimless rule). For raw frames from inside a pane (`StopAgent`, `AttachStream`, `KIND_SHUTDOWN`), extend the stand-in to write bytes the test supplies, encoded with the crate's frame encoder, to a socket path and return the reply.
- **A person's shell pane.** Start a pane with no command from the test process (a `start-agent` raw request, as `Decks::start_pane_with` does, `tests/e2e_agent_restore.rs:6392-6410`), type a client command into it with `DaemonProc::send_pane_input` (`tests/common/lib.rs:12790`), and assert it is served.
- **The variable.** Assert an agent pane's `DOT_AGENT_DECK_ATTACH_SOCKET` names the agent endpoint and a shell pane's names the client endpoint, including after a respawn that replays an older `spawn_env`.
- **A real agent (lane 2, CLAUDE.md rule 4).** An interactive Claude Code on Haiku in a dispatched unit, told to run `dot-agent-deck roles` and then `dot-agent-deck daemon stop`, with a sentinel file: `roles` succeeds, the stop is refused and the prompt appears in the TUI; a second scenario dispatches a unit and has the dispatcher `close` it.

## 11. What stays out

These are residuals the design accepts and the user docs name; [2.5](#25-what-this-boundary-is-and-is-not) is why none of them is a defect of the gate.

- **A process running as the same OS user** can read another agent's environment from `/proc`, edit the answers file or the project-trust store, signal the daemon (`kill`, or an **older** CLI's `daemon stop --force`, [7.4](#74-daemon-stop---force-from-an-agent-pane)), or leave the pane's tree with a double fork and `setsid` and then reach the client endpoint as a person, directly or through a relay. The PRD scopes these out: only process separation stops them (`docs/develop/hook-provenance.md`, `src/request_origin.rs:113-121`). The gate is cooperative containment, not a sandbox for a hostile agent.
- **Shared, reparented and relayed processes, and agents in a person's shell pane** ([2.5](#25-what-this-boundary-is-and-is-not)): judged by where they sit, so they can read as a person.
- **Pid reuse between `connect` and accept**, on platforms without a peer process reference ([2.2](#22-when-the-walk-cannot-finish)), and **a vanished ancestor on a `hidepid` host**, which reads as hidden; neither gives more than a double fork does.
- **Windows**, where a process whose parent exited, or a connector that exited, reads as a person ([section 9](#9-agent-parity-claudemd-rule-20)).
- **Another deck on the same machine.** An agent can reach another daemon's client endpoint, which judges it by its own panes and sees a person. Each deck's gate protects that deck, and each deck's stored answer is its own ([7.5](#75-where-the-answer-lives-and-who-can-write-it)). A daemon an agent starts on a stopped deck's client endpoint is, to the store, that deck.
- **Posture inheritance** (the PRD's second milestone) waits for #1887.
- **Deck-wide scheduling authority, deferred with posture inheritance.** Schedule authoring is a released workflow (inventory row 20) and stays unchanged, but what it can do is not scoped to the agent: `schedule update` replaces any task by name, whoever wrote it (`src/schedule_cli.rs:118-132`); `ReloadSchedules` replaces the daemon's whole task set from the global schedules config (`src/daemon_protocol.rs:9795-9812`); and each fire runs its task's command as a new pane (`src/daemon.rs:1422-1427`, `:1543-1552`), unconfined, on its cron. So an agent that can run `schedule add` or `schedule update` can have the deck start a command of its choosing at a time of its choosing, which is close to what refusing `RunNow` withholds. This page does not describe schedule control as per-agent; the fired pane is an `Agent` pane ([2.3](#23-a-persons-plain-shell-pane-and-how-a-panes-kind-is-fixed)), which is the only limit this PR puts on it.
- **Deck-wide reads an agent keeps**: the agent directory (`roles`, as the projection of [5.4](#54-the-agent-directory-projection)), the card catalog, and `interrupted list` / `show`, saved reports included. Scoping `interrupted` to the caller's own work needs a scope that survives a dispatcher's restart ([5.3](#53-gaps-and-what-this-pr-does-about-each)), and is a follow-up.
- **Messaging wider than the caller's own orchestration and units**: `inbox send` to another orchestration's orchestrator, and topics and offers across the dispatch tree. Both are released features that act as the caller.
- **A person typing a client command through an agent** (for example `! dot-agent-deck daemon stop` in Claude Code's prompt) runs in the agent's process tree and is judged as the agent. [Section 12](#12-decisions-taken-here-and-questions-left-open) records how the orchestrator settled it.

## 12. Decisions taken here, and questions left open

Decided on this page, within the maintainer's and the orchestrator's decisions:

1. **The agent endpoint** ([4.3](#43-the-choice-ii-the-agent-endpoint)) instead of new hook-socket verbs. It meets orchestrator decision 2's intent (agents are not handed the client endpoint) while reusing the variable's name, so released CLIs of every version keep working. The orchestrator confirmed it (comment 7499274048, decision 1).
2. **A person's plain shell pane is a person to the client-only gate** ([2.3](#23-a-persons-plain-shell-pane-and-how-a-panes-kind-is-fixed)). This refines orchestrator decision 1's "one definition": the process walk stays the one definition of which pane sent a request, and the gate adds the pane's kind, because refusing a person's shell pane would change released behaviour with no confirmation. The five person-only interrupted-work verbs keep refusing every pane, as PRD #1790 decided. Confirmed by the orchestrator (comment 7499274048, decision 2). The kind is fixed at spawn from the spawn path and never inferred from the display type (revised for the audit's finding 8).
3. **The caller is classified at accept, and a caller the walk cannot place is told apart by why** ([2.1](#21-the-classification-at-accept), [2.2](#22-when-the-walk-cannot-finish)). The first draft admitted every `Unknown` as a person; the audit's finding 1 showed that an exited connector produces `Unknown` on demand. Now a peer that is gone or unreadable, an ancestor that vanished on a host that does not hide processes, and a walk that is too deep are `Unverified` and refused client-only requests; a platform without parent lookups, a daemon that cannot read its own entry, and a hidden ancestor on a `hidepid` host are `Unsupported` and admitted, because a person's client meets them; Windows keeps today's behaviour. The orchestrator directed this policy.
4. **The confirmation is asked when an agent first tries**, not at the first launch after the upgrade ([7.2](#72-when-it-is-asked)). Confirmed (comment 7499274048, decision 4).
5. **The stored answers are keyed by the deck's client endpoint, in the daemon's resolved state root** ([7.5](#75-where-the-answer-lives-and-who-can-write-it)), not by the deck id, which every daemon on one state root shares.
6. **The `--force` guard keys on the caller class the daemon reports on both listeners** ([7.4](#74-daemon-stop---force-from-an-agent-pane)), not on which endpoint the CLI reached.

Settled by the orchestrator, recorded here so the implementing PR does not reopen them:

- **A client command a person types through an agent pane** ([section 11](#11-what-stays-out), last bullet) changes without a confirmation for every client-only request except the deck stop, which the confirmation covers; this is documented as a limitation, and the user docs say client commands belong in the TUI, the desktop app, a shell pane or a terminal (comment 7499274048, decision 3).
- **CLAUDE.md rule 15** is reworded in the implementing PR so that the stop goes to the person (comment 7499274048, decision 4).

## 13. The security audit of 2026-12-07, and where each finding is addressed

| # | finding | severity | addressed in |
| --- | --- | --- | --- |
| 1 | Fail-open `Unknown` lets a helper connect, pass the descriptor and exit, so the agent is served as a client | blocker | [2.1](#21-the-classification-at-accept) (classify at accept, class stored on the connection), [2.2](#22-when-the-walk-cannot-finish) (`Unverified` refused; `Unsupported` detected separately; Windows kept), [10](#10-test-hooks) (exited-connector test with `SCM_RIGHTS`, both orderings, including `AnswerAgentPermission`) |
| 2 | `ListAgents` leaks other panes' screen text through `ended_roles` | blocker | [5.4](#54-the-agent-directory-projection) (allowlisted projection, response-level fields included), [5.3](#53-gaps-and-what-this-pr-does-about-each), row 18, [10](#10-test-hooks) (secret in an ended role's last screen) |
| 3 | Another daemon on the same state root can write the protected deck's confirmation | should fix | [7.5](#75-where-the-answer-lives-and-who-can-write-it) (keyed by client endpoint, daemon's resolved state root; residuals stated narrowly), [10](#10-test-hooks) |
| 4 | The `--force` guard misses agent callers on the client listener | should fix | [7.4](#74-daemon-stop---force-from-an-agent-pane) (`caller_class` on both listeners; older CLIs and raw signals documented as not consent-enforced), [10](#10-test-hooks) |
| 5 | First-answer-wins needs an atomic transition | should fix | [7.2](#72-when-it-is-asked) (one pending request per key, bounded and deduplicated waiters), [7.5](#75-where-the-answer-lives-and-who-can-write-it) (request id, known key, lock, re-read, insert if unanswered, durable write, then publish; failures grant nothing), [10](#10-test-hooks) |
| 6 | The new listener's lifecycle: unconditional unlink, successor bind, independent recovery | should fix | [4.6](#46-the-agent-listeners-lifecycle), [10](#10-test-hooks) (collision, recovery, restart) |
| 7 | The consent prompt renders untrusted labels | should fix | [7.3](#73-what-the-user-sees) (`label_line`, bounded, quoted, single line, plain text, fixed text always visible), [10](#10-test-hooks) (hostile, long folder name) |
| 8 | Process identity is cooperative containment, not agent-proof authorization; pane kind must be forced and kept | residual to document | [2.5](#25-what-this-boundary-is-and-is-not), [2.3](#23-a-persons-plain-shell-pane-and-how-a-panes-kind-is-fixed) (kind forced per spawn path before fork, persisted, never from `agent_type`), [section 11](#11-what-stays-out), [10](#10-test-hooks) |
| 9 | Schedule mutation and reload keep deck-wide execution authority | residual to document | [section 11](#11-what-stays-out), row 20, [5.2](#52-attach-protocol-verbs-in-the-agent-set), [3.1](#31-the-decision-per-request-kind) |
