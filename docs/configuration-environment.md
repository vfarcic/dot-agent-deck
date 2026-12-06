# Environment Variables

The environment variables DOT Deck (`dot-agent-deck`) reads: socket and file paths, logging, the experimental flag, the daemon's behaviour, remote and desktop settings, and the variables the deck sets for its agents. Set a variable the daemon reads where the daemon starts, then restart the daemon: `dot-agent-deck daemon stop`, then start a client from a shell that has the variable. The files these variables point at are on [Configuration](configuration.md).

## Where to set them

**Variables are read by the process that has them.** The daemon is usually started for you by the first client that needs one, and it inherits that client's environment and working directory. After that, setting a variable in a new shell does not reach the running daemon. To apply a variable the daemon reads, stop it and start a client from an environment that has the variable:

```bash
dot-agent-deck daemon stop                    # may refuse while agents are running; see below
DOT_AGENT_DECK_LOG=1 dot-agent-deck           # the new TUI starts a new daemon with it
```

- `daemon stop` refuses while the daemon runs agents that would not come back with their conversation after the restart, orchestration roles among them, and names them; a worker of a `clear = true` role that is between tasks does not hold it up, since it would start fresh for its next task anyway. `--force` stops it anyway and ends those agents. Agents that come back with their conversation do not hold it up ([Interrupted Work → What comes back on its own](interrupted-work.md#what-comes-back-on-its-own)). `dot-agent-deck daemon status` lists what it manages.
- **Desktop app**: set the variable in the environment you launch the app from. An app opened from the Dock, Finder or an application menu does not get variables exported in your shell profile.
- **A daemon run as a service**: set it in the service and restart the service ([Run the Daemon as a Service](daemon-service.md#credentials-and-other-environment)).

## Paths and endpoints

| Variable | Default | Read by | Meaning |
| --- | --- | --- | --- |
| `DOT_AGENT_DECK_SOCKET` | `$XDG_RUNTIME_DIR/dot-agent-deck.sock`; without `XDG_RUNTIME_DIR`, `<temp dir>/dot-agent-deck-<uid>/hook.sock` | each process | Socket agents' hooks and `work-done`/`delegate` send events to. The daemon passes its socket path to the agents it starts. |
| `DOT_AGENT_DECK_ATTACH_SOCKET` | `$XDG_RUNTIME_DIR/dot-agent-deck-attach.sock`; without `XDG_RUNTIME_DIR`, `<temp dir>/dot-agent-deck-<uid>/attach.sock` | each process | Socket the desktop app and the TUI connect to. |
| `DOT_AGENT_DECK_STATE_DIR` | `$XDG_STATE_HOME/dot-agent-deck`, else `~/.local/state/dot-agent-deck` (`%LOCALAPPDATA%\dot-agent-deck` on Windows) | the client that starts a daemon, and the daemon | Where a daemon started in the background writes `daemon.log` (its output) and `spawn.lock`, and where the daemon keeps its saved results (`retained-reports/`). An empty value counts as unset. |
| `DOT_AGENT_DECK_BIN` | unset | each agent's hooks | The absolute path of a `dot-agent-deck` executable for agents' hooks to run instead of the installed one their hook settings name. Agents started from an environment that has it report through that binary; other agents keep using the installed one. Only an absolute path is honoured: an empty value, a bare name or a relative path counts as unset. It applies once the hooks were installed by a release that writes the variable into them ([Troubleshooting › Hooks](troubleshooting-agents.md#hooks)). On Windows, Claude Code and Codex hooks do not honour it; the OpenCode plugin and the Pi extension do. It does not change the commands the deck writes for agents to run, such as the doorbell's `inbox fetch` or a task's `work-done`: those name the `dot-agent-deck` the daemon runs from. |
| `DOT_AGENT_DECK_CONFIG`, `DOT_AGENT_DECK_SESSION`, `DOT_AGENT_DECK_KEYBINDINGS`, `DOT_AGENT_DECK_SCHEDULES`, `DOT_AGENT_DECK_REMOTES`, `DOT_AGENT_DECK_DESKTOP_CONFIG`, `DOT_AGENT_DECK_CONFIG_GEN_STATE`, `DOT_AGENT_DECK_STAR_PROMPT`, `DOT_AGENT_DECK_ANTIGRAVITY_NOTICE` | see [Where configuration lives](configuration.md#where-configuration-lives) | the process reading that file | Full path of that file. |

`<temp dir>` is `$TMPDIR` when set, else `/tmp`; on macOS `$TMPDIR` is normally a per-user directory under `/var/folders`. The deck creates `dot-agent-deck-<uid>` with mode `0700`. If another user already owns a directory of that name, the daemon uses a sibling named `dot-agent-deck-<uid>.` followed by 16 random hex digits instead, and clients find it without configuration. On Windows the endpoints are the named pipes `\\.\pipe\dot-agent-deck-<user>-hook` and `\\.\pipe\dot-agent-deck-<user>-attach`.

To see where the running daemon is listening, run `dot-agent-deck daemon endpoint`; it prints the attach endpoint only when a live daemon answered there. When you set either socket variable, set it to the same value for each process that should reach the same daemon, and pick a directory only you can write to. Without them, those processes also need the same `XDG_RUNTIME_DIR` and `TMPDIR`: a process with a different value looks for a different socket and does not find the running daemon, and a TUI started that way starts a daemon of its own.

## Logging

| Variable | Default | Meaning |
| --- | --- | --- |
| `DOT_AGENT_DECK_LOG` | unset (no log file) | Turns on the log file for the process that has it, including a daemon it starts. `1` or an empty value writes to `/tmp/dot-agent-deck.log` on macOS and Linux and to `dot-agent-deck.log` in the temp directory on Windows; any other value is the file path. The file is appended to. The daemon reads it only when it starts, so a running daemon has to be restarted to pick it up; see [Troubleshooting › Enabling Debug Logs](troubleshooting.md#enabling-debug-logs), which also covers the desktop app. |
| `RUST_LOG` | `error,dot_agent_deck=info` | Verbosity of that log, in [`tracing` filter syntax](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html), added after the default: `RUST_LOG=dot_agent_deck=debug` raises the deck to debug. It does nothing unless `DOT_AGENT_DECK_LOG` is also set. |

A daemon started in the background also writes its standard output and error to `daemon.log` in the state directory ([Paths and endpoints](#paths-and-endpoints)), whether or not `DOT_AGENT_DECK_LOG` is set.

## Features

| Variable | Default | Meaning |
| --- | --- | --- |
| `DOT_AGENT_DECK_EXPERIMENTAL` | unset | `1`/`true` turns the experimental flag on, any other value turns it off; wins over `[features]`. See [Turn on experimental features](configuration.md#turn-on-experimental-features). |
| `DOT_AGENT_DECK_FEATURES_CONFIG` | unset | Path of the `.dot-agent-deck.toml` whose `[features]` table sets the flag. |

## Daemon behaviour

Set these in the daemon's environment ([Where to set them](#where-to-set-them)). Millisecond values must be whole non-negative numbers; a value that is not is ignored with a warning in the log, and a value above the maximum is lowered to it.

| Variable | Default | Meaning |
| --- | --- | --- |
| `DOT_AGENT_DECK_AUTO_RESTORE` | unset | `off`, `0`, `false` or `no` (any case) stops the daemon bringing back on its own the agents a restart stopped, and `on`, `1`, `true` or `yes` turns it on, whatever `daemon.restore_after_restart` says. Unset, or any other value, `daemon.restore_after_restart` decides. See [Interrupted Work](interrupted-work.md#turn-off-bringing-agents-back). |
| `DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS` | `30` | The daemon exits this many seconds after it has no attached client, no agents and no enabled schedules. `0` keeps it running. A value that is not a whole number uses the default. |
| `DOT_AGENT_DECK_HOOK_PROVENANCE` | enforce | `warn` (any case) makes the daemon accept, with a warning, a `work-done`/`delegate`/`dispatch` or a status update from an agent pane that carries no hook capability token, which happens when the `dot-agent-deck` on the agent's `PATH` is older than the daemon. Any other value keeps refusing. See [Troubleshooting](troubleshooting-orchestration.md#work-done-dispatch-or-delegate-fails-with-refused--hook-capability-token). |
| `DOT_AGENT_DECK_WAITING_NOTICE_DEBOUNCE_MS` | `30000` | How long a delegated worker must stay waiting for input, or stopped on an error, before its orchestrator is told. `0` turns both reports off; maximum `600000`. See [Idle Workers & Notifications](idle-workers-and-notifications.md#tune-or-turn-off-the-other-reports). |
| `DOT_AGENT_DECK_ROLE_START_SPACING_MS` | `3000` | The least time between the starts of the fresh agents of `clear = true` workers handed tasks at the same time, across the daemon's orchestrations, so their first requests do not hit the provider's rate limit together. A worker with no other start just before it starts at once. `0` turns the spacing off; maximum `60000`. See [Orchestration](orchestration-delegation.md#what-clear-does-to-delivery). |
| `DOT_AGENT_DECK_COORDINATION_RETENTION_DAYS` | `14` | Each time the deck writes an orchestration's context into the project's `.dot-agent-deck/` directory, it deletes the Markdown files there last modified more than this many days ago, except saved copies of long messages (`inbox-message-*.md`), saved dispatch tasks (`dispatch-task-*.md`), hand-off briefs (`handoff-*.md`) and files whose name starts with a dot. An `orchestrator-context.md` left by an earlier version is deleted whatever its age, even with `0`. Subdirectories and symlinks are left alone. `0` turns the age-based deletion off; a value that is not a whole number uses the default. Set it where both the TUI and the daemon are started, since either can start an orchestration. |
| `DOT_AGENT_DECK_RETAINED_REPORT_MAX_BYTES` | `268435456` (256 MiB) | How much the daemon keeps in its saved-results directory for one daemon run before it refuses new dispatches. See [Saved results and reports](troubleshooting-orchestration.md#saved-results-and-reports). A value that is not a whole number uses the default. |
| `DOT_AGENT_DECK_RETAINED_REPORT_MAX_FILES` | `4096` | How many files the daemon keeps there for one daemon run before it refuses new dispatches. Values are kept between `1` and `65536`; one outside that range is moved to the nearer end, with a warning in the log. A value that is not a whole number uses the default. |
| `DOT_AGENT_DECK_DISPATCH_FALLBACK_SLOTS` | `16` | How many dispatch results the daemon holds in memory when it cannot write them to disk, before it refuses new dispatches. A value that is not a whole number uses the default. |
| `OTEL_EXPORTER_OTLP_ENDPOINT` and the other standard `OTEL_*` variables | unset | With an OTLP endpoint set, the daemon sends a record of each agent run to that OpenTelemetry backend and passes the configuration on to the agents it starts, the same for the desktop app and the TUI. See [Telemetry](telemetry.md), and [Where to set the variables](telemetry.md#where-to-set-the-variables) for the desktop app, a daemon run as a service and remote hosts. |

The retired delivery settings `DOT_AGENT_DECK_DELEGATE_READINESS_BUFFER_MS`, `DOT_AGENT_DECK_DELEGATE_RETRY_SCHEDULE_MS`, `DOT_AGENT_DECK_DELEGATE_NO_EVENT_WINDOW_MS`, `DOT_AGENT_DECK_DRAFT_DEFER_CAP_MS`, `DOT_AGENT_DECK_SEED_FALLBACK_SECS` and `DOT_AGENT_DECK_SESSION_START_WAIT_MS` have no effect. A daemon started with one set logs a warning; remove it from your launch environment. Message delivery is described on [Message Delivery](orchestration-delivery.md#delivery-in-the-desktop-app-and-the-tui).

The doorbell variables `DOT_AGENT_DECK_DOORBELL_CLAUDE`, `DOT_AGENT_DECK_DOORBELL_CODEX` and `DOT_AGENT_DECK_DOORBELL_ANTIGRAVITY` are on [Configuration → Turn the doorbell off](configuration.md#turn-the-doorbell-off-for-claude-code-codex-or-antigravity).

## Remote and desktop

| Variable | Default | Meaning |
| --- | --- | --- |
| `DOT_AGENT_DECK_SSH_PROBE_TIMEOUT_SECS` | `10` | Seconds `connect` and the remote checks allow an ssh probe, kept within `1`–`3600`. Raise it for slow links; see [Remote Recipes](remote-recipes.md). |
| `DOT_AGENT_DECK_BINARY` | unset | The `dot-agent-deck` executable the desktop app starts a local daemon with. Unset, the app looks next to its own executable, then in its parent directories, then on `PATH`. If it is set to something that is not an executable file, the app reports `DOT_AGENT_DECK_BINARY is not an executable file: <path>`. |

## Set by the deck

The deck puts these in each agent's environment; you do not set them. `DOT_AGENT_DECK_PANE_ID` names the pane and `DOT_AGENT_DECK_PANE_CAPABILITY` carries the token that lets that pane's `work-done`, `delegate`, `dispatch` and status updates be accepted. Running those commands in a shell the deck did not start (a plain terminal, or a tool that strips the environment) fails because these are missing; see [Orchestration](orchestration.md) and [Troubleshooting](troubleshooting.md).

In a pane that another agent drives (an orchestration worker, or a single-agent unit started by `dispatch`) the deck also sets `CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION=false`, which turns off Claude Code's prompt suggestions there: each one costs a model request, and that pane takes its work from the orchestrator or from its task rather than from you. The orchestrator, a dispatcher and the panes you open yourself keep Claude Code's own setting.
