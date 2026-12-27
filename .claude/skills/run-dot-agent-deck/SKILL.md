---
name: run-dot-agent-deck
description: Run, build, smoke-test, and screenshot the dot-agent-deck binary against an isolated sandbox. Use when asked to "run dot-agent-deck", "launch the TUI", "take a screenshot of the dashboard", "verify the CLI smoke", or "test a change locally" against the dot-agent-deck binary.
---

# Run dot-agent-deck

`.claude/skills/run-dot-agent-deck/driver.sh` runs the binary against a fresh sandbox in a temporary directory, captures the dashboard with tmux and checks that it shuts down cleanly. Paths below are relative to the repo root.

**Always go through the driver, and never launch the TUI bare from an agent.** Without its environment overrides the TUI attaches to the user's running daemon and shows their real sessions, or contends on its lock files, and installs hooks into the agents' real config files. The driver redirects `HOME`, the XDG directories and each `DOT_AGENT_DECK_*` path (sockets, locks, state, config, session, schedules, log), and drops the other `DOT_AGENT_DECK_*` variables it inherits except `DOT_AGENT_DECK_EXPERIMENTAL`. To run a branch build by hand, use `task run` ([`docs/develop/local-run.md`](../../../docs/develop/local-run.md)), which has a sandbox too.

## Build

```bash
cargo build --release
```

Debug builds visibly stutter, but are enough for a quick smoke with `DAD_BIN=target/debug/dot-agent-deck`. The driver does not build. It needs `tmux` on `PATH`, which the devbox shell does not provide.

## Run

```bash
./.claude/skills/run-dot-agent-deck/driver.sh all
```

The driver starts a tmux server and a daemon of its own, and stops exactly those two before it deletes the sandbox, also when a step fails. Use your own tmux server too if you drive the TUI by hand: a session on a tmux server that is already running does not receive your variables, so the TUI would attach to the user's real daemon.

- `cli`: `--version`, `--help`, `init` and `validate`. Right for a change to the CLI or to config loading.
- `tui`: starts the dashboard under tmux at 120×40, waits up to 8 s for it to draw, saves a `capture-pane` screenshot, quits with `Ctrl+C` then `Enter`, and checks that the session and the sandbox daemon ended.
- `all` (default): both.

A clean run ends with `OK`. The line before it names the screenshot, a new file per run that you delete when you are done with it; set `DAD_SCREENSHOT=<path>` to choose the path. `No active agents` in it confirms the sandbox is isolated: a run that was not would list the user's sessions. The bottom rows are the button bar, which differs between command mode and a pane.

The driver covers the CLI, the first frame and the quit dialog. Behaviour inside the daemon, PTYs, delegation and reattach is covered by the tests, which CLAUDE.md rules 2 and 5 name.

## When you drive the TUI yourself

- **`Ctrl+C` opens a Detach/Stop/Cancel dialog** with Detach selected; `Enter` confirms. Detach leaves the daemon running, so press `Down` first to choose Stop. Pause about 0.5 s between the two keys, because a back-to-back send drops one.
- **Give it at least 24×80.** On a smaller terminal the dialog clips and `Enter` does not reach the button.

## After editing `.dot-agent-deck.toml`

Run `dot-agent-deck validate`. In a file that does not parse, such as one with an unescaped `"` inside a double-quoted `command`, the deck finds no role: later delegates lose the role's prompt and its `clear = true` restart, with only a warning in the daemon's log. Write `\"`, or use a single-quoted string. The smoke run above does not show this.

## Troubleshooting

| Symptom | Fix |
|---|---|
| `binary not found at …/target/release/dot-agent-deck` | Build first. |
| `the sandbox daemon did not open its socket …` | Read the daemon output the driver dumps. |
| `TUI did not render within 8s` | Read the pane the driver dumps, and rerun with `RUST_LOG=debug` set for the driver. |
| `TUI did not exit after Ctrl+C + Enter` | The dialog probably did not open. Read the dumped pane; if the button bar is missing too, rebuild. |
