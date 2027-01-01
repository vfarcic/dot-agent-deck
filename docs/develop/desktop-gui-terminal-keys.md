# The desktop app: keys, copy and paste in an agent's terminal

Read this before you change what a key sends to an agent, in the desktop app or the TUI, or how text is copied and pasted. The TUI's own copy is in [clipboard.md](clipboard.md).

## Keys in an agent's terminal

xterm.js encodes keys itself, and for almost every key its bytes are the TUI's (`keyevent_to_bytes` in `src/app/ui.rs`). `desktop/src/lib/terminalKeys.ts` holds the exceptions. A key it does not name is left to xterm.js.

**Rules:**

- **The two clients send the same bytes.** `tests/fixtures/editing-shortcuts.json` is the shared table, and tests on both sides check each row of it. Change the table and both clients together.
- **The same table on every platform.** The TUI cannot know which keyboard it serves, because its host may be at the other end of an SSH connection. The maintainer settled that the desktop does the same. Only the paste key depends on the platform, and that is the webview's platform (`keyPlatform()`) and not the daemon's.
- **Send a modified key as itself**, even when that makes it do nothing in some agent, because that is what lets each agent apply its own binding.
- Do not claim a key while an input method is composing, or one pressed with AltGr, which Windows reports as Ctrl+Alt.
- Of the Cmd or Super chords, claim only Left, Right and Backspace. The others belong to the app and the system.
- xterm.js has **one** slot for a custom key handler, and `TerminalViewport.tsx` uses it. Copy and the zoom keys use capture-phase listeners instead.

**What the exceptions send:**

| Key | Bytes | Without the exception |
|---|---|---|
| Shift+Enter, Ctrl+Enter | `ESC[13;2u`, `ESC[13;5u` | CR, which submits |
| Ctrl+/ | 0x1f | nothing |
| Cmd/Super+Left, +Right | 0x01, 0x05 | nothing |
| Cmd/Super+Backspace | 0x15 | DEL, one character |
| Ctrl+Backspace | 0x17 | BS, one character |
| Ctrl+Delete, Alt+Delete | `ESC d` | `ESC[3;<m>~`, see below |

**What the agents do with those bytes.** Measured in September and October 2026 with Claude Code 2.1.284 to 2.1.287, Codex 0.156.1, OpenCode 1.18.33 and 1.18.34, and Pi 0.84.4. An agent can change this in any release, so measure again before you rely on a row:

| Bytes | What happens |
|---|---|
| CR | Submits in all five. |
| `ESC[13;2u`, and LF (Ctrl+J) | A new line in all five. |
| `ESC[13;5u` | Claude Code **submits** (its `chat:sendNow`), OpenCode adds a new line, and Codex and Pi ignore it. Do not map Ctrl+Enter to a new line: that takes the binding away from Claude Code. |
| 0x01, 0x05, 0x15, 0x17, `ESC d` | Start of line, end of line, delete to the start, delete the previous word, delete the next word, in all five. They act on the cursor's line of a longer draft. |
| `ESC[1;3D` and `ESC[1;3C`, `ESC[1;5D` and `ESC[1;5C` | A word left and right in all five. |
| `ESC[3;5~`, `ESC[3;3~` | **Not a word delete everywhere.** `ESC[3;3~` deletes everything after the cursor in Claude Code, and `ESC[3;5~` deletes one character there and does nothing in Pi. |
| `ESC ESC[D` and similar | Codex types `[D` into the draft. |
| `ESC[127;5u` | Nothing in Pi. |
| Home and End with a modifier | Differs by agent and is often ignored. OpenCode selects with Shift, and Pi moves with Ctrl. |

**To measure again**, start the agent in a private tmux server, type `alpha beta gamma` without a CR, move the cursor, send one sequence with `tmux send-keys -H`, and type an `X` to see where the cursor is. Send one sequence for each press: a burst made Claude Code type part of it as text.

**Application cursor mode.** A program that sends `ESC[?1h` gets the arrows, Home and End as `ESC O A` and so on, in both clients. None of the five agents used it at its prompt. It matters for programs such as `vim` and `less`. The TUI reads the mode from the pane's own vt100 parser, and turns it off when a pane gets a new child process.

**Known differences and limits:**

- **On Linux the desktop does not see Super.** WebKitGTK reports Super+Left as a plain Left. Following the Super key's own press and release was rejected, because a window manager can take the release, and the next plain arrow would then be translated.
- What the TUI can translate is limited by what the user's terminal sends. A Cmd chord arrives as Super only from a terminal that reports it under the kitty keyboard protocol. A terminal can instead map the chord to a readline byte such as Ctrl+A, which the TUI passes on unchanged, so a Cmd chord that works without the protocol is not a fault. Without the protocol, Ctrl+Backspace arrives as Ctrl+H, which some terminals also send for a plain Backspace, so the TUI passes it on unchanged. The user page has [the settings for each terminal](../keyboard-shortcuts.md#in-the-tui-what-your-terminal-passes-on).
- The clients still differ for Super together with another modifier, for PageUp, PageDown, Insert and F1 to F12 with a modifier, and for Alt+Tab.

**Paste keys** (`leavesPasteToWebview`): Cmd+V on macOS, Ctrl+V or Ctrl+Shift+V on Windows, and Ctrl+Shift+V on Linux. The handler returns `false` and does not cancel the event, so the webview pastes into xterm.js. Ctrl+V on macOS and Linux goes to the agent, where Claude Code reads it as "paste an image".

**Tests:** `terminalKeys.test.ts`, `TerminalViewport.keys.test.tsx` (the real xterm.js in jsdom), `desktop/e2e/agent-terminal-input.spec.ts` (both browser engines), the `keyevent_*` tests in `src/app/ui.rs`, and `embed/key-forwarding/003`. None of them runs a real agent.

## Copying out of an agent's terminal

Both ways below write through `writeClipboardText` (`desktop/src/lib/clipboard.ts`).

**The copy keys** (`desktop/src/lib/terminalCopy.ts`): Ctrl+Shift+C and Cmd+C on each platform. On Windows, plain Ctrl+C also copies **while text is selected**, and clears the selection. On macOS and Linux, plain Ctrl+C always goes to the agent. This is a maintainer decision (issue #1705).

**The agent's own copy (OSC 52).** An agent that reads the mouse, such as Claude Code, gets the drag itself, so xterm.js has no selection to copy. The agent asks for the copy with `ESC ] 52`, and `osc52CopyText` (`desktop/src/lib/osc52.ts`) decides. `src/osc52.rs` applies the same rules in the TUI:

- **Do not answer a read request** (`?`). Text that an agent prints could otherwise read what the user copied last.
- A request that is malformed, empty or not UTF-8 leaves the clipboard as it was.
- Above 1 MiB, drop the copy and do not cut it, because a part would paste as if it were whole.
- **Do not honour a request in replayed output.** Opening a pane replays its scrollback, and each old copy would overwrite the clipboard. `replay` in `TerminalViewport.tsx` marks that output. A copy made in the instant before the attach's first chunk is therefore lost.
- A read-only pane can still copy.
- Writes go through `copyInOrder`: one at a time, and only the newest waits. A write that has not settled after 5 s stops holding up the next. When a late one lands last, `writeClipboardText` writes the newest text again.

**Tests:** `TerminalViewport.clipboard.test.tsx`, `osc52.test.ts`, `clipboard.test.ts`, `embed/clipboard/001`, and `terminal_002` and `terminal_004` in the [driver tier](desktop-gui-driver-tier.md).

## Pasting into an agent's terminal on macOS

On macOS, WKWebView's `paste` event could carry older text than the clipboard held (issue #1964). In the app on macOS, `TerminalViewport` therefore claims the event and reads the clipboard through the plugin's `read_text`. Why WebKit does it is not settled.

The read takes time, so `createPasteQueue` (`desktop/src/lib/terminalPaste.ts`) keeps the order: an Enter pressed straight after Cmd+V waits for the paste. A read that fails, or takes longer than `PASTE_READ_TIMEOUT_MS` (2 s), pastes nothing and lets the rest go. Linux, Windows and a plain browser keep the webview's own paste.

This read is the reason the app's capability grants `read_text`. A request from an agent must not reach it.

## Text an input method is composing (issue #3100)

xterm.js draws composed text at the terminal's own cursor. Claude Code in a Windows pane hides that cursor, leaves it where its last draw ended, and paints its own as one inverse cell ([Claude Code's cursor](agent-messaging.md#native-windows-prd-2828)). So while the cursor is hidden, `desktop/src/lib/terminalComposition.ts` puts the text at the painted one, and it keeps the text inside the pane at the end of a line, where the browser would otherwise scroll the pane sideways. It wraps xterm's `updateCompositionElements`, an internal checked against 6.0.0; without it composition is xterm's own again, which `desktop/e2e/terminal-composition.spec.ts` catches.

In the TUI the user's terminal draws the composed text at its cursor, so `draw_frame` leaves the hidden cursor on the painted one (`src/app/painted_cursor.rs`, `mode/cursor/003`).

On Linux, Claude Code 2.1.358, Codex 0.180.0 and OpenCode showed the terminal's cursor at their prompt, and Pi painted its own over the hidden one (captured 2026-12-30). Antigravity's recorded composer shows the terminal's cursor too. No test here drives a real input method on Windows.
