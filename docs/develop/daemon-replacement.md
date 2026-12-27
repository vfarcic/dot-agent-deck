# When the daemon is replaced while a client is open

> **Developer / maintainer reference.** Not published. Read it before you add a request to `src/daemon_client.rs`, act on an agent id a client already holds, or change what either client shows after a deck restart. Whether a change breaks compatibility is [`versioning.md`](versioning.md)'s question.

A daemon can be replaced behind the same socket while the TUI or the desktop app stays open. That raises two separate questions, and passing the first does not answer the second:

1. **Is this daemon compatible?** The protocol gate answers it.
2. **Is this the daemon the agent id came from?** The process binding answers it.

The tests are `lifecycle/handshake/011` to `/014`, the gate and binding tests in `src/daemon_client.rs`, `src/ui_restart_surface_tests.rs`, and the `*Incarnation*` and `restartDrop` tests under `desktop/src/`.

## The protocol gate

A long-lived client's handle is built with `DaemonClient::with_protocol_gate`. Each gated request opens its own connection with `Hello { follow_on: true }` and is written **on that same connection**, only after an `ok` reply that names this binary's `PROTOCOL_VERSION` and advertises `hello-follow-on`. Any other reply is an error and nothing is sent. A check on a connection of its own would not do, because the daemon could be replaced between the check and the request.

- **The TUI** checks the protocol alone.
- **The desktop app** uses `with_protocol_gate_admitting`, which runs its full `classify_handshake` on each of those replies, so a daemon it refused at connect is refused on every gated request unless **Connect anyway** is armed. The difference is [a decision](tui-desktop-parity.md#a-documented-difference-admitting-a-daemon-a-declared-contract-break-away-prd-1666-part-2).

**The comment on the `protocol_gate` field in `src/daemon_client.rs` lists which requests are gated and which are not; keep it current.** Attaches, listings, subscriptions, starts, and requests that create, change or end state the deck holds for an agent are gated. These are not, and each says why at its call:

- what reads `Hello` itself, which is the gate's own input;
- read-only discovery and observation, whose results a start uses only through a gated start;
- focus and resize, two best-effort geometry controls;
- recovery and upgrade verbs (reload schedules, run now, close agents, stop and restart the daemon), which must be able to reach a daemon of another build. The desktop app's **Replace daemon** and **Stop daemon** use them as well as the CLI.

One-shot CLI commands use an ungated handle on purpose (`an_ungated_client_keeps_the_one_shot_policy`).

## The process binding

**Agent ids and TUI pane ids are counters that restart at 1 in each daemon process.** A viewer token starts with such a counter too, and its 128 random bits (PRD #2662) make a repeat unlikely, not impossible. A replacement of the same build passes every compatibility check and can hold unrelated agents under the ids a client still has.

`AttachResponse::instance_id` on the `Hello` reply names the daemon process, and `Incarnation` in `src/daemon_client.rs` carries it. The rules:

- **Record the incarnation beside every agent id a client holds**, taken from the `Hello` on the connection that listed, started or attached the agent. Never re-read it from a later listing, frame or resync.
- **Act through `DaemonClient::bound_to(incarnation)`.** The handle sends the request only on a connection whose own `Hello` names that process. Otherwise it sends nothing and fails with `ClientError::DaemonRestarted`, which both clients show as the agent being gone. For a run of requests before any id is known, such as an orchestration launch, bind the whole run first with `bound_to_current`.
- **A missing incarnation fails closed.** `Incarnation::same_process` is never true for an unnamed process, and a handle bound to one sends nothing (`ClientError::DaemonUnnamed`).
- **Bind a resize that carries a viewer token**, although resize is not gated: a replacement that recognised a recycled token would take it for another client's viewer.
- The binding is checked in the client only. A field for the daemon to compare would protect only against a sender that skips the `Hello`, and that sender would skip the field too.

A changed process says that the old agent is not reachable through this daemon. It does not prove that the agent's own process stopped, because a crash or a `SIGKILL` runs no teardown ([`daemon-teardown-paths.md`](daemon-teardown-paths.md)).

The identity is 16 random bytes. If OS randomness fails, a Linux daemon builds one from the boot id, its pid and its start time; on macOS and Windows it refuses to start, rather than use a value a successor could repeat (`try_daemon_instance_id`). The Linux fallback does not tell apart an `exec` into a successor, which the daemon does not do, or two pid namespaces behind one socket.

### In the TUI

- `PaneAttachment` holds a pane's agent id, viewer token and incarnation under one lock, so a reader cannot pair an old id with a new process.
- The UI passes the controller a `BoundPane` (pane id and incarnation). `held_incarnation` resolves it: a card learned from a named process is bound to that process, even when a local pane for another process has the same pane id. Otherwise the controller's own attach record decides, and with none a gated controller sends nothing.
- Auto-reattach reattaches a pane only on the pane's own process. A successor that holds an agent under the same pane id is refused, and the pane is marked `PaneLostReason::DeckRestarted`.
- A rename refused after it was shown goes back to the last name the deck confirmed, once no rename of that pane is unanswered.

### In the desktop app

- Maps of terminals, sessions and pending attaches are keyed with `boundAgentKey` (deck, agent, incarnation). The bare id is for local uses only, such as selection, row numbers and DOM keys.
- Output chunks and geometry pushes carry the incarnation too, so a successor under a reused id gets a terminal of its own and none of its predecessor's output.
- An open view keeps the incarnation it was opened with. It closes when a snapshot reuses its id under another process or no longer lists it, and is never resolved again to a new agent.
- The held handshake (`DaemonLinks`) is dropped when a terminal stream or the watcher's subscription ends. A handshake in flight compares the endpoint's invalidation count before it publishes, so an old classification cannot come back.

## What a client drops and shows after a restart

Both clients drop the replaced process's agents and name them in one notice, held until the user dismisses it. The wording and the differences between the clients are in [`tui-desktop-parity.md`](tui-desktop-parity.md#the-restart-notice-and-where-the-two-clients-differ-after-a-deck-restart-prd-1666-part-2).

**Dropping is local.** No stop, close or unit cleanup is sent to either daemon, so a dispatched unit's worktree and branch stay on disk. Closing the client's own attach connection does not reach any agent the new process runs.

**In the TUI, only the event stream decides which process is current** (`AppState::learn_stream_incarnation`). An attach answered by one process is no evidence that another one is older. When the stream opens on another named process:

- the previous process is recorded in `replaced_processes`, and every card learned from another named process is removed and queued for the render loop, which drops its pane and tab slot (`process_restart_drops`);
- a card for a pane the TUI started or attached itself (`insert_placeholder_session_learned`) is drawn when it came from the stream's process or from an unnamed one. From a process recorded as replaced it is stale: it is named in the notice and not drawn. From any other process it is held until the stream next opens on a named process, or until its pane closes;
- the names and the selection under dropped keys are forgotten, so an agent under a reused id inherits neither.

**The new process's agents get cards from the resync's snapshot**, because the broadcast that announced them went out while no stream was open (`seed_successor_cards`, `card_unseen_agents`). When a role of an orchestration has no card or was never placed in a tab, the orchestration's surface is queued again and the render loop builds or grows its tab (#1800). When the restarted deck reuses the pane ids of a tab the TUI already shows, `retire_slots_a_restart_left` removes the old slots first, so that the new roles get a tab of their own (#1913).

**The desktop app** compares the process of each connected listing with the one before it (`observeRestarts`). It therefore notices a restart across a disconnection, and a deck that restarted with no agents.
