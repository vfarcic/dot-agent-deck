# The desktop app: the agent pane and its terminal

Read this before you change what opens an agent's pane, which terminals are attached, or how a terminal gets its size. Keys, copy and paste are in [desktop-gui-terminal-keys.md](desktop-gui-terminal-keys.md), and the **Brief** tab beside **Terminal** is in [fleet-view.md](fleet-view.md#the-brief-tab-prd-3014).

An agent's pane opens over the Dashboard. `AgentPaneFrame` (`desktop/src/App.tsx`) is the dialog around it, and `AgentTile` (`desktop/src/components/AgentTile.tsx`) the pane itself. The Dashboard stays mounted beneath.

## Which agent a terminal belongs to

Agent ids are numbered from 1 by each daemon process, so two decks both have an agent `1`, and a restarted deck uses `1` again. State found by a bare agent id shows one machine's output, or sends your typing, under another agent's name. Both have happened here.

- Pass an `AgentTarget`: `{ deckId, agentId, incarnation }`. `incarnation` names the daemon process.
- Key maps with `agentKey(deckId, agentId)`, or `boundAgentKey` where the daemon process matters (`desktop/src/lib/agentKey.ts`). Do not split a key back apart, and do not key a `Map` on the target object, which is a new object on each render.
- **Capture the identity when the thing is created**, and do not read the current selection when it is used. A frame, an attach or a resize that arrives late still belongs to the deck it was started on. `deliverTerminal` therefore takes the target from the closure that opened the attach, and a geometry event finds its session by session id.
- **Clearing a cache when the selection moves is not a boundary**, because a late event fills it again. Key the entry instead.
- In the crate, a `TerminalSession` stores the endpoint it was attached over, and write, resize and detach use that. `terminal::endpoint_for_deck` matches an id from the webview against the observed decks, so that the webview cannot supply an address.

## The attach model

`DeckBridge.setShownTerminals(targets)` declares which terminals are on screen, and it is what makes the bridge attach. Each attach opens a daemon connection and replays the scrollback.

- **Shown terminals are always attached**, and the limit does not apply to them.
- **A terminal that is no longer shown stays attached, in a warm set** of up to `MAX_WARM_TERMINALS` (3), so going back to it costs no replay. The one left longest ago goes first.
- **Declaring an empty set also empties the warm set.** The Dashboard shows no terminals, so it holds none.
- **Call it once for each render commit, with the whole set.** Two declarations in one commit leave a pane with a dead terminal or an attached terminal nobody sees, and neither fails loudly. `useShownTerminals` in `DeckShell` is the one owner. `AgentOverview` declares nothing.
- **`undefined` and `[]` differ.** `undefined` means "I am not the owner" and makes no call. `[]` detaches everything, so do not write `targets ?? []`.
- **Declare an agent only when its record still resolves and its deck is connected** (`paneDeckAttachable`). The bridge attaches the shown set again on each snapshot, so an ended agent left in it would open a connection each time. The same expression decides whether the pane shows a terminal or says why it has none, so keep it one expression.

**A change of selection detaches no terminal.** What ends a session is: its deck leaves the observed set (`detach_decks_outside`), its daemon is stopped or replaced (`detach_deck`), or the app exits (`detach_all`). Tests in `terminal.rs` drive `retarget_selection` itself, because a test of the helper alone stays green when the wrong caller comes back.

## Decisions about the pane

- **Each agent on the Dashboard opens with a live terminal, on whichever deck it runs.** The maintainer: "It's a control plane from which you can access any agent and interact with it." Do not gate the control on the selected deck.
- **Opening or closing a pane does not move the selected deck** and writes no settings. An earlier version switched decks to do it, and attributed one deck's state to another.
- **A deck that is not answering gets a sentence and no terminal** (`data-terminal-state="unreachable-deck"`), because an empty terminal would look like an agent with nothing to say. The state is separate from `terminalInputState`, whose words are the daemon's own.
- **A pane whose agent has ended closes.** Everything it shows comes from the agent's record.
- **There is exactly one live `TerminalViewport` for an agent.** Two would send two sizes for one terminal in turn, and the registry entry of one would replace the other's.
- **It is a real modal.** `useInertBackground` marks what is outside the pane `inert`, by walking up from the pane, so that a control added later is covered too. The effect has no dependency array on purpose, so that a notice that appears while the pane is open is covered as well.
- **It has one component.** Its look is CSS under `data-presentation="overlay"`. The base rules hide `.agent-panel` and `.agent-tabs` below 680 px, and the pane must override that or it opens with no terminal. jsdom does not evaluate media queries, so `desktop/e2e/agent-pane-narrow.spec.ts` is what checks it.
- **While the terminal has focus, `Escape` goes to the agent.** `Ctrl+D` moves the keyboard between the terminal and the pane, as in the TUI. With focus outside the terminal, `Escape` closes the pane. `[`, `]` and `n` move to another agent, outside the terminal and text fields only.

Renaming an agent exists only in the TUI.

## Who decides a terminal's size

A PTY has one size, and the daemon decides it. **The client that claimed focus last decides**, for each agent it shows: the smallest size over that client's own viewers that have reported one. With no such claim, the daemon takes the smallest over all viewers that have reported. The app claims focus when its window gains it, and when it attaches a terminal while its window is focused.

- **Another client of the same agent is resized too**, and one with a smaller window clips at its right and bottom edges until it is used again. That is the accepted cost.
- A viewer that has not measured itself yet counts for nothing, so the size may settle a frame or two after an attach.
- The daemon applies claims at most once per `FOCUS_REAPPLY_INTERVAL` (250 ms, `src/agent_pty.rs`), and only the newest of a burst, so that two clients cannot make a terminal redraw without end. The app drops a claim it has not sent when its window's focus changes, so a slow deck cannot take the size back later.

xterm draws the grid the daemon **applied** and not the one the pane asked for. In a test, look at both: `resizeTerminal` reports the same numbers whether or not the applied size is used.

**What the tests prove about a resize:**

| Question | Covered by |
|---|---|
| The app asks for the right size and draws the applied one | `TerminalViewport.test.tsx`, with a fake xterm |
| The pane fills the window, and the Dashboard stays mounted | `desktop/e2e/agent-pane-overlay.spec.ts` |
| The daemon's rule | `resize/policy/*` in `tests/e2e_pty_size_policy.rs`, with stand-in clients |
| The size inside a real PTY after a window resize and a zoom, and the app's focus claim | `terminal_005`, and `terminal_003` for the focus claim (quarantined, issue #3110), in the [driver tier](desktop-gui-driver-tier.md), on Linux |
| A pane being opened and closed, a TUI beside the app, and macOS | [the manual check](desktop-gui-manual-checks.md#the-agent-pane-and-the-pty-resize-nobody-else-checks) only |
