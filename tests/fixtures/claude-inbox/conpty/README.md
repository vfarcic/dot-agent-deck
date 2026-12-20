# Claude Code and Codex screens drawn through ConPTY

What a Windows daemon read from the pseudoconsole of a pane from the agent's launch on, saved unchanged on 2026-12-19 on Windows Server 2025 (10.0.26100). Every pane had 30 rows and 110 columns. No agent was signed in and no prompt was sent: Claude Code was started with a made-up, invalid API key, and Codex stopped at its sign-in page. The text was read through before it was committed; it names no person, account, address or machine.

| File | Agent | What it ends on |
|---|---|---|
| `claude-term.bin` | Claude Code 2.1.353, `TERM=xterm-256color` | the empty input box, drawn with `❯` |
| `claude-wt.bin` | Claude Code 2.1.353, `WT_SESSION` set | the empty input box, drawn with `❯` |
| `claude-idle.bin` | Claude Code 2.1.353, neither variable set | the empty input box, drawn with `>` |
| `claude-half.bin` | Claude Code 2.1.353, neither variable set | the input box holding `half typed`, drawn with `>` |
| `../../codex-inbox/conpty/codex-signin.bin` | Codex 0.179.0 | the sign-in page; before it, the empty input box |

ConPTY writes its own sequences, not the agent's. Two differences matter to the deck: it sends no line break after a row that fills the pane, and at start-up the `ESC[2J ESC[H` that begins Claude Code's recorded launches on Linux does not come through. These files hold no size change.

Read by `doorbell_036_screens_drawn_through_conpty` (`tests/doorbell_screen_profiles.rs`) and the `doorbell_044_…_drawn_through_conpty_…` tests (`tests/doorbell_evidence_state.rs`).
