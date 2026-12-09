# Environment Variables

The environment variables DOT Deck (`dot-agent-deck`) reads: socket and file paths, logging, the experimental flag, the daemon's behaviour, remote and desktop settings, and the variables the deck sets for its agents. Set a variable the daemon reads where the daemon starts, then run `dot-agent-deck daemon stop` and start a client from a shell that has it. The files these variables point at are on [Configuration](configuration.md).

## Where to set them

**A variable is read by the process that has it.** The daemon is usually started by the first client that needs one and inherits that client's environment and working directory; a variable set later in another shell does not reach it. To apply one:

```bash
dot-agent-deck daemon stop                    # may refuse while agents are running
DOT_AGENT_DECK_LOG=1 dot-agent-deck           # the new TUI starts a new daemon with it
```

- **`daemon stop` refuses** while the daemon runs agents that would not come back with their conversation, such as orchestration roles, and names them; `--force` stops it anyway and ends them ([What comes back on its own](interrupted-work.md#what-comes-back-on-its-own)). `dot-agent-deck daemon status` lists what it manages.
- **Desktop app**: set the variable where you launch the app; an app opened from the Dock, Finder or an application menu does not get variables from your shell profile.
- **A daemon run as a service**: set it in the service and restart the service ([Run the Daemon as a Service](daemon-service.md#credentials-and-other-environment)).

## Paths and endpoints

| Variable | Default | Read by | Meaning |
| --- | --- | --- | --- |
| `DOT_AGENT_DECK_SOCKET` | `$XDG_RUNTIME_DIR/dot-agent-deck.sock`; without `XDG_RUNTIME_DIR`, `<temp dir>/dot-agent-deck-<uid>/hook.sock` | each process | Socket agents' hooks and `work-done`/`delegate` send events to. |
| `DOT_AGENT_DECK_ATTACH_SOCKET` | `$XDG_RUNTIME_DIR/dot-agent-deck-attach.sock`; without `XDG_RUNTIME_DIR`, `<temp dir>/dot-agent-deck-<uid>/attach.sock` | each process | Socket the desktop app and the TUI connect to. In an agent's pane the deck sets it to the agent socket instead ([Set by the deck](#set-by-the-deck)). |
| `DOT_AGENT_DECK_STATE_DIR` | `$XDG_STATE_HOME/dot-agent-deck`, else `~/.local/state/dot-agent-deck` (`%LOCALAPPDATA%\dot-agent-deck` on Windows) | the client that starts a daemon, and the daemon | Where a background daemon writes `daemon.log` and keeps its saved results. |
| `DOT_AGENT_DECK_BIN` | unset | each agent's hooks | Absolute path of a `dot-agent-deck` for agents' hooks to run instead of the installed one, for agents started from an environment that has it. On Windows, Claude Code and Codex hooks ignore it. |
| `DOT_AGENT_DECK_CONFIG`, `DOT_AGENT_DECK_SESSION`, `DOT_AGENT_DECK_KEYBINDINGS`, `DOT_AGENT_DECK_SCHEDULES`, `DOT_AGENT_DECK_REMOTES`, `DOT_AGENT_DECK_DESKTOP_CONFIG`, `DOT_AGENT_DECK_CONFIG_GEN_STATE`, `DOT_AGENT_DECK_STAR_PROMPT`, `DOT_AGENT_DECK_ANTIGRAVITY_NOTICE` | see [Where configuration lives](configuration.md#where-configuration-lives) | the process reading that file | Full path of that file. |

`<temp dir>` is `$TMPDIR`, else `/tmp`. If another user owns `dot-agent-deck-<uid>` there, the daemon uses a sibling with a random suffix, and clients find it. On Windows the endpoints are the named pipes `\\.\pipe\dot-agent-deck-<user>-hook` and `\\.\pipe\dot-agent-deck-<user>-attach`.

`dot-agent-deck daemon endpoint` prints where the running daemon listens. Every process that should reach the same daemon needs the same socket variables, or without them the same `XDG_RUNTIME_DIR` and `TMPDIR`; a TUI that looks elsewhere starts a daemon of its own. Put custom sockets in a directory only you can write to.

## Logging

| Variable | Default | Meaning |
| --- | --- | --- |
| `DOT_AGENT_DECK_LOG` | unset (no log file) | Turns on the log file for the process that has it, including a daemon it starts. `1` or an empty value writes to `/tmp/dot-agent-deck.log` on macOS and Linux (`dot-agent-deck.log` in the temp directory on Windows); any other value is the file path. A running daemon has to be restarted to pick it up ([Enabling Debug Logs](troubleshooting.md#enabling-debug-logs), which also covers the desktop app). |
| `RUST_LOG` | `error,dot_agent_deck=info` | Verbosity of that log, in [`tracing` filter syntax](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html): `RUST_LOG=dot_agent_deck=debug` raises the deck to debug. Needs `DOT_AGENT_DECK_LOG`. |

A daemon started in the background also writes its output to `daemon.log` in the state directory.

## Features

| Variable | Default | Meaning |
| --- | --- | --- |
| `DOT_AGENT_DECK_EXPERIMENTAL` | unset | `1`/`true` turns the experimental flag on, any other value off; wins over `[features]` ([Turn on experimental features](configuration.md#turn-on-experimental-features)). |
| `DOT_AGENT_DECK_FEATURES_CONFIG` | unset | Path of the `.dot-agent-deck.toml` whose `[features]` sets the flag. |

## Daemon behaviour

Set these in the daemon's environment ([Where to set them](#where-to-set-them)). A value that is not a whole number is ignored (with a warning for millisecond values), and one above the maximum is lowered to it.

| Variable | Default | Meaning |
| --- | --- | --- |
| `DOT_AGENT_DECK_AUTO_RESTORE` | unset | `off`, `0`, `false` or `no` stops the daemon bringing back the agents a restart stopped; `on`, `1`, `true` or `yes` turns it on. Otherwise `daemon.restore_after_restart` decides ([Interrupted Work](interrupted-work.md#turn-off-bringing-agents-back)). |
| `DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS` | `30` | The daemon exits this many seconds after it has no client, no agents and no enabled schedules. `0` keeps it running. |
| `DOT_AGENT_DECK_HOOK_PROVENANCE` | enforce | `warn` accepts, with a warning, a `work-done`/`delegate`/`dispatch` or status update without a hook capability token, as from an older `dot-agent-deck` on the agent's `PATH` ([Troubleshooting](troubleshooting-orchestration.md#work-done-dispatch-or-delegate-fails-with-refused--hook-capability-token)). |
| `DOT_AGENT_DECK_WAITING_NOTICE_DEBOUNCE_MS` | `30000` | How long a delegated worker must stay waiting for input, or stopped on an error, before its orchestrator is told. `0` turns both reports off; maximum `600000` ([Idle Workers & Notifications](idle-workers-and-notifications.md#tune-or-turn-off-the-other-reports)). |
| `DOT_AGENT_DECK_ROLE_START_SPACING_MS` | `3000` | Least time between starts of fresh `clear = true` workers handed tasks together, so their first requests do not hit the provider's rate limit at once. `0` turns it off; maximum `60000` ([Orchestration](orchestration-delegation.md#what-clear-does-to-delivery)). |
| `DOT_AGENT_DECK_COORDINATION_RETENTION_DAYS` | `14` | When the deck writes an orchestration's context into the project's `.dot-agent-deck/`, it deletes Markdown files there older than this, except saved messages (`inbox-message-*.md`), dispatch tasks (`dispatch-task-*.md`), hand-off briefs (`handoff-*.md`) and dot-files. `0` turns it off. Set it where both the TUI and the daemon start. |
| `DOT_AGENT_DECK_RETAINED_REPORT_MAX_BYTES` | `268435456` (256 MiB) | How much the daemon keeps in its saved-results directory per run before it refuses new dispatches ([Saved results and reports](troubleshooting-orchestration.md#saved-results-and-reports)). |
| `DOT_AGENT_DECK_RETAINED_REPORT_MAX_FILES` | `4096` | How many files it keeps there before refusing new dispatches, `1`–`65536`. |
| `DOT_AGENT_DECK_DISPATCH_FALLBACK_SLOTS` | `16` | Dispatch results held in memory when they cannot be written to disk, before new dispatches are refused. |
| `OTEL_EXPORTER_OTLP_ENDPOINT` and the other standard `OTEL_*` variables | unset | Send a record of each agent run to that OpenTelemetry backend ([Telemetry](telemetry.md), [Where to set the variables](telemetry.md#where-to-set-the-variables)). |

`DOT_AGENT_DECK_DELEGATE_READINESS_BUFFER_MS`, `DOT_AGENT_DECK_DELEGATE_RETRY_SCHEDULE_MS`, `DOT_AGENT_DECK_DELEGATE_NO_EVENT_WINDOW_MS`, `DOT_AGENT_DECK_DRAFT_DEFER_CAP_MS`, `DOT_AGENT_DECK_SEED_FALLBACK_SECS` and `DOT_AGENT_DECK_SESSION_START_WAIT_MS` have no effect; a daemon started with one logs a warning, so remove it from your launch environment.

The doorbell variables `DOT_AGENT_DECK_DOORBELL_CLAUDE`, `DOT_AGENT_DECK_DOORBELL_CODEX` and `DOT_AGENT_DECK_DOORBELL_ANTIGRAVITY` are on [Configuration → Turn the doorbell off](configuration.md#turn-the-doorbell-off-for-claude-code-codex-or-antigravity).

## Remote and desktop

| Variable | Default | Meaning |
| --- | --- | --- |
| `DOT_AGENT_DECK_BINARY` | unset | The `dot-agent-deck` the desktop app starts a local daemon with. Unset, the app looks next to its own executable, then in its parent directories, then on `PATH`. A path that is not an executable reports `DOT_AGENT_DECK_BINARY is not an executable file: <path>`. |
| `DOT_AGENT_DECK_SSH_PROBE_TIMEOUT_SECS` | `10` | Seconds `connect` and the remote checks allow an ssh probe, `1`–`3600`. Raise it for slow links ([Remote Recipes](remote-recipes.md)). |

## Set by the deck

The deck puts these in each agent's environment; you do not set them. `DOT_AGENT_DECK_PANE_ID` names the pane and `DOT_AGENT_DECK_PANE_CAPABILITY` carries the token that lets its `work-done`, `delegate`, `dispatch` and status updates be accepted, so those commands fail in a shell the deck did not start ([Orchestration](orchestration.md), [Troubleshooting](troubleshooting.md)).

In an agent's pane, `DOT_AGENT_DECK_ATTACH_SOCKET` names the deck's agent socket, which sits next to its own socket with `-agent` added to the name (`dot-agent-deck-attach-agent.sock` beside `dot-agent-deck-attach.sock`). Where that name would be too long for a socket, the agent socket is a short one in your own per-user folder instead, or beside the deck's socket when that socket already lives there. A value you pass for an agent is replaced.

Over the agent socket an agent can send deck messages, `close` the panes it started, list `roles`, read the agent-card catalog, run `interrupted list` and `interrupted show`, and reload schedules. Everything else the desktop app and the TUI can do, such as starting, stopping or restarting agents, answering prompts or changing settings, is refused from an agent's pane on either socket; do it in the desktop app, the TUI or a terminal outside the deck. Stopping the deck (`daemon stop`) is refused too unless you let agents do it ([When an agent asks to stop the deck](#when-an-agent-asks-to-stop-the-deck)). A plain shell pane you open for yourself keeps the deck's own socket and the client commands it had. The deck tells the two apart by which pane a connection comes from; this keeps an agent from using the deck's own commands to act as you, and is not a sandbox against an agent set on getting around it.

It does not stop a process that has left its pane, such as a background process whose parent exited or a helper several panes share (Codex's shared app server, for one); an agent you start by hand in your own shell pane; a command you type through an agent, such as `! dot-agent-deck daemon stop` in Claude Code; an agent reaching another deck on the same machine; or what any program running as your user can do directly, such as stopping the daemon with `kill`. On Windows, a process whose parent has exited counts as you. On a machine where the deck cannot look up which process started which, such as a Unix other than Linux and macOS, or a Linux whose `/proc` the deck cannot read, it cannot tell which pane a connection to its own socket comes from, so a process in an agent's pane that connects there is served as you. To keep an agent from these, run it as another user, in a container or in a VM.

### When an agent asks to stop the deck

The first time an agent in a deck pane runs `dot-agent-deck daemon stop` (with or without `--force`), DOT Deck asks you once whether agents may stop the deck, and remembers your answer. Until you answer, the agent's stop is refused and nothing is stopped; the agent is told it will get a deck message with your answer.

The question opens in the desktop app (over whatever is open) and in the TUI (over the dashboard or the pane you are in, once no other dialog is open), titled **Let agents stop the deck?**. It names the asking pane and its folder (the desktop app, which can show several decks, also names the deck that asks, by its name in your deck list and its address), says that stopping the deck stops every agent it runs, and offers two answers:

- **Keep it to me** (the default; `k` in the desktop app and the TUI): an agent's `daemon stop` is refused from then on with `Refused: the person keeps stopping the deck to themselves. Ask them to stop it from the TUI, the desktop app or a terminal outside the deck.`
- **Let agents stop the deck** (`a` in the desktop app and the TUI): agents may stop the deck from then on, `--force` included.

In the desktop app, click a button or say "keep it to me" or "let agents" while voice control is on; a bare "stop" or "close" answers nothing. `Esc` (in either client) puts the question away without answering; it opens again the next time an agent asks.

If the question on screen changes around the time you speak (in the pause before your words, while you say them, or while DOT Deck works out what you said; another deck's question takes its place, or it closes, even if the same question opens again because an agent asked again), a spoken answer answers no question and DOT Deck says so; read the question that is shown and say it again. That includes a change your own answer caused: with two decks asking, answering the first by voice brings up the second deck's question, and if the next thing you say answers it, that answer is refused once; say it again and it is answered. A question that pops up while voice is already listening, with no question on screen before it, is answered normally, and a change of question holds back only the two spoken answers, not your other spoken commands.

In the TUI, a terminal too small to show the whole question shows "Enlarge the terminal to answer." instead, and of the question's keys only `Esc` works until you make the terminal larger; in the desktop app, a window too small (or zoomed too far) to show the deck, the pane, the folder and both answers says "Enlarge the window or zoom out to answer.", and until it can show them only `Esc` and a click on an answer that is in view work.

After you answer, a notice in the desktop app or the status line in the TUI says which you chose, and each agent that asked gets a deck message with your answer, so an agent you allowed can run its stop again.

The answer belongs to that deck and survives restarts. It is kept in `agent-permissions/answers.json` in the deck's state directory (`~/.local/state/dot-agent-deck/` by default; `DOT_AGENT_DECK_STATE_DIR` moves it), outside your projects, and no `dot-agent-deck` command an agent runs changes it. A program running as your user can still edit that file directly, as it can any of your files. To be asked again, delete that file, or remove that deck's entry from it, while the deck is stopped. The answer is kept per deck socket, so a deck that starts on another socket (another `DOT_AGENT_DECK_ATTACH_SOCKET`, or a moved runtime directory) asks again.

The question covers `daemon stop` from this release's `dot-agent-deck`. An older `dot-agent-deck` binary's `daemon stop --force`, run in an agent's pane, does not ask and is not refused, and neither is stopping the daemon process directly with `kill`. If the deck does not answer `daemon stop --force` in time, nothing is stopped; to stop a deck that does not answer, use the `kill` (or, on Windows, `taskkill`) command that refusal prints.

In a pane another agent drives (an orchestration worker, or a single-agent unit from `dispatch`), the deck also sets `CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION=false`, turning off Claude Code's prompt suggestions, which each cost a model request. Panes you open yourself keep Claude Code's own setting.
