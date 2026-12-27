# The desktop app: the Dashboard, and several daemons at once

Read this before you change the Dashboard (`desktop/src/components/AgentOverview.tsx`) or anything that must stay right when the app watches several daemons. The Dashboard is the app's only base screen: an agent's pane opens over it ([desktop-gui-agent-pane.md](desktop-gui-agent-pane.md)). Its Fleet mode is in [fleet-view.md](fleet-view.md), and the host load it shows in [host-metrics.md](host-metrics.md).

## All daemons: the fleet

**All daemons** (`selection = "all"`) makes the app watch the local deck and each configured row that has a socket path (`EndpointSettings::connectable_endpoints`). Each has its own tunnel, watcher and connection, and its own section on the Dashboard. A row without a socket path (`unconfigured_decks`) gets a section that says it is not configured, and one whose watcher has not reported yet gets a waiting section. Both count in the total and not among the daemons that answered.

### `socketPath` is a label; `deckId` is the key

Key anything about a deck on `connection.deckId`, and use `connection.socketPath` only as text to show. `socketPath` is `Endpoint::describe()`, which leaves out the remote socket path, the key file and the jump host, so two daemons on one host look the same in it. When the webview used it as a key, those two folded into one healthy-looking section.

`deckId` is `EndpointIdentity::wire_id()` (`deck-<16 hex>`), a hash over the whole endpoint, so a new endpoint field joins the key by itself. The hash is written out in `src/daemon_client.rs`, because the standard library's may change between Rust releases, and the webview stores the token across restarts.

Agent ids are numbered from 1 by each daemon, so two decks both have an agent `1`. Use the composite key: `agentKey(deckId, agentId)`, or `boundAgentKey`, which adds the daemon process's `incarnation`, for anything that becomes a request to the daemon ([why](desktop-gui-agent-pane.md#which-agent-a-terminal-belongs-to)). A composite key distinguishes no better than its weakest part.

### Read connection state per deck

`deckKind`, `localOnlyReason`, `stopDaemonReason`, `projectActionsReason` and the like describe one deck. Reading them from the selected deck would enable or disable another deck's buttons. `selectionFallback` is the exception, because it describes the selection.

### Counts cover the decks that answered

The counters in the header add up the decks that answered, and the daemon counter beside them (`2/3`) says how many did. Do not add zero for a silent deck: its number of agents is unknown, and the wrong sum looks right. With no deck answering, the counters read `—` and not `0`, because a failed reconnect keeps the previous snapshot's agents. For the same reason a silent deck's section shows its note and no rows.

### Fleet membership rides on every snapshot

`DesktopSnapshot.fleet` lists the observed deck ids, the selected one first, and is never empty. A deck that **joins** announces itself by emitting, and one that **leaves** produces no event, so this list is how the webview learns to drop it. Prune **after** folding in the snapshot, and not before: a watcher that is being torn down can land one last snapshot for its own deck, and pruning first would bring that deck back. Treat an empty list as a malformed payload.

### One slow deck must not hold up the others

`DaemonLinks` and `EndpointTunnels` hold a gate **per deck** while a connection is established, and their map's lock only for the lookup and the insert. Do not hold a map's lock across an await: one unreachable deck would then queue each other deck's handshake behind its timeout.

**A teardown can happen while a connection is being established**, and that deck has no map entry yet for it to remove. `desktop/src-tauri/src/generation.rs` is the counter that notices: read it before the await and compare it after, under the map's lock, and when it moved, use the result and do not publish it. Without that, a deck the user just removed keeps an authenticated `ssh` child. The watcher registry uses the same counter to tell its own claim from a later one.

The gate in `EndpointTunnels::acquire` is not covered by the test that covers the one in `DaemonLinks`, because that test stalls at `hello()`, which comes after it.

`AppliedSelection` holds the selected and the observed decks under one lock. Do not split them: a reader between two writes would see one old and one new value, and open a second `ssh` child.

### What a deck costs

A connected remote deck holds one `ssh` child, one thread that drains its error output, a forwarded socket, about two daemon connections and a watcher task. **No code limits how many decks can be configured.** What hurts first is the rate of snapshots: `SNAPSHOT_COALESCE_INTERVAL` applies to each watcher, so the webview merges as many streams as there are decks, however few agents they run. One shared coalescer was rejected because it would let one deck stall another.

Terminals are not multiplexed. The frame header has no stream id, so each attached terminal costs a connection and a daemon task, and changing that is a protocol change. That is why the Dashboard shows rows and no terminals.

## The connection states

Each is a state of one deck, and a fleet can show several at once.

| State | What the section says | In the fixture preview |
|---|---|---|
| Connected | Its agents, in groups | `state=crowded` has fifteen agents in several groups |
| Connected, no agents | That no agent runs yet, and how to start one. It is not a failure. | `state=empty` |
| Disconnected | Why, with the one remedy that fits: **Start daemon** or **Reconnect** | `state=disconnected` |
| Incompatible | Which side is older, and what each button it offers does ([wording](desktop-gui-connection.md#what-a-refusal-says-and-where-the-detail-goes)) | `state=error` |
| Not configured | To press **Test connection** in Settings | none |
| Waiting | That the app has not heard from it yet | the fourth deck of `state=fleet` |

The initial `loading` state shares its `status` with Waiting, and `connection.pending` tells them apart. Waiting ends: a deck's replies are bounded by `DECK_REPLY_TIMEOUT` (15 s) and the forward by `FORWARD_READY_TIMEOUT` (30 s). A new await between a deck joining and its first snapshot needs a bound too, or a silent deck waits for ever with no failure to show.

The connection message appears only when it says more than the lamp. It must stay for a deck connected through **Connect anyway**, whose status is `connected`, so the condition is `!connected || buildStampMismatchOnly` and not "hide when connected".

## Columns

- **A column shows a value the daemon reports.** Rows render from `OverviewAgent`, a `Pick<>` of `AgentSession`, and `COLUMN_FIELDS` is checked against it, so a column for `model`, `cost`, `tokens`, `contextPercent`, `worktree` or `attempt` does not compile. The daemon has none of those. When it gains one, extend the projection.
- **An absent value is an empty cell**: no dash, no placeholder, no guess. An empty **CLI** cell means the daemon named no command.
- **The name column cannot be removed**, and `orderedColumns` puts it back whatever is stored. The default is name, status, uptime and working directory.
- **There is no deck column**, because the section already names the deck.
- `readStoredColumns` turns each unusable stored value into something that renders. Keep that in mind when you rename or retire a column, because an older build may have stored its id.
- **Do not hide a column by window width.** The user chose it. The table scrolls as a whole instead: the legend and the group cards share one `--overview-grid` template inside `.overview-table-region`. Keep a fixed minimum in each track (`minmax(150px, 1.3fr)`, and not `minmax(0, …)`), or the columns shrink to nothing and no scrollbar appears.
- **A menu that closes on an outside press** listens on `pointerdown` and keeps its trigger inside its root element. With `click`, it closes late, and with the trigger outside, one press closes and reopens it.

Text from a daemon passes through `desktop/src/lib/displayText.ts` before it is shown, in attributes too. Grouping, sorting and keys use the raw value.

## Grouping

`groupAgents` groups one deck's agents by the daemon's `TabMembership`: standalone agents first, as the TUI's dashboard tab is, then orchestrations with roles in `roleIndex` order, then modes, which only an older TUI still creates. Call it for one deck at a time. Over a merged list it would put two machines' roles on one card.

## Last activity and uptime

- **Last activity** is `last_activity_ms`, the time of the newest event the daemon saw. A restarted daemon has no sessions, so the cell is empty. It must not come from `SessionState.started_at`, which is set to the current time when a session is hydrated.
- **Uptime** is `spawned_at_ms`, the moment the daemon started the process, so an agent that has reported nothing has one too. A `clear = true` delegation starts the worker again and resets it. Do not fill either value in with the current time.
- `displayActivity` and `displayUptime` share one guard (`relativeTo`): a value that is absent, unusable or more than a minute in the future shows nothing. The event's time comes from the machine that ran the hook, so a small lead is normal, and "just now" for a stamp far ahead would be invented.
- When the watcher seeds its state from a full reply, it keeps the reply's activity time only if that is newer than what it holds and not in the future (`seed_hydrated_session`). Otherwise each reply would make a quiet agent look active.
