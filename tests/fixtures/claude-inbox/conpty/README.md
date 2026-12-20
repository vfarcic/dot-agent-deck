# Claude Code and Codex screens drawn through ConPTY

What a Windows daemon read from the pseudoconsole of a pane from the agent's launch on, saved unchanged on 2026-12-19 on Windows Server 2025 (10.0.26100). Every pane had 30 rows and 110 columns. No agent was signed in and no prompt was sent: Claude Code was started with a made-up, invalid API key, and Codex stopped at its sign-in page. The text was read through before it was committed; it names no person, account, address or machine.

| File | Agent | What it ends on |
|---|---|---|
| `claude-term.bin` | Claude Code 2.1.353, `TERM=xterm-256color` | the empty input box, drawn with `❯` |
| `claude-wt.bin` | Claude Code 2.1.353, `WT_SESSION` set | the empty input box, drawn with `❯` |
| `claude-idle.bin` | Claude Code 2.1.353, neither variable set | the empty input box, drawn with `>` |
| `claude-half.bin` | Claude Code 2.1.353, neither variable set | the input box holding `half typed`, drawn with `>` |
| `../../codex-inbox/conpty/codex-signin.bin` | Codex 0.179.0 | the sign-in page; before it, the empty input box |

ConPTY writes its own sequences, not the agent's. Two differences matter to the deck: it sends no line break after a row that fills the pane, and at start-up the `ESC[2J ESC[H` that begins Claude Code's recorded launches on Linux does not come through. The files in this folder hold no size change; those under `resize/` do.

Read by `doorbell_036_screens_drawn_through_conpty` (`tests/doorbell_screen_profiles.rs`) and the `doorbell_044_…_drawn_through_conpty_…` tests (`tests/doorbell_evidence_state.rs`).

## Size changes: `resize/`

Both agents in a pane of 30 rows and 110 columns that then went to 30x120, 30x110, 30x109 and at once back to 30x110, 35x110, 30x110, and through the deck's own nudge, 30x109 and 300 ms later 30x110. Saved on the same machine and day, the bytes unchanged. The `.json` beside each holds what the tests read: the start size, each change as `[byte, rows, columns]`, the length of each read, and, where a prompt was sent, the bytes at which it was typed and sent, or at which the line was cleared.

The two recordings with a finished turn, `claude-turn` and `codex-quiet`, start at 40 rows and 110 columns. They go through the same eight changes (45 rows in place of 35), then get the prompt `hello there`, and go through the eight again. A stand-in for the model on the same machine answered it, with a made-up key; nobody was signed in. They were saved on 2026-12-20.

| File | Agent | What it shows |
|---|---|---|
| `resize/claude-empty` | Claude Code 2.1.353, `TERM=xterm-256color` | the empty input box |
| `resize/claude-half` | the same | a line typed and not sent, which Ctrl-U clears at the end |
| `resize/claude-turn` | the same | the empty input box, a prompt and its answer, the empty input box |
| `../../codex-inbox/conpty/resize/codex-box` | Codex 0.179.0 | the empty input box and the notice `⚠ 1 warning · f2 to view` |
| `../../codex-inbox/conpty/resize/codex-box-again` | the same, a second run | the same; an old frame follows Codex's `ESC[?2026h`/`ESC[?2026l` pair |
| `../../codex-inbox/conpty/resize/codex-quiet` | Codex 0.179.0 | the empty input box without the notice, a prompt and its answer, the box |
| `../../codex-inbox/conpty/resize/codex-signin` | Codex 0.179.0 | the sign-in page |

After a size change ConPTY first repaints the screen it holds, the old one cut or padded to the new size, and only then passes on what the agent draws. Claude Code hides the terminal's cursor once, at its start, and paints its own. Read by the `doorbell_044_…_windows_…` tests (`tests/doorbell_evidence_state.rs`).
