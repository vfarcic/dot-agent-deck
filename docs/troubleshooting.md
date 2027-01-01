# Troubleshooting

DOT Deck (`dot-agent-deck`) troubleshooting starts from what you see, says what causes it, and gives the commands that fix it. Start with `dot-agent-deck daemon status` and a debug log (`DOT_AGENT_DECK_LOG=1 dot-agent-deck`). Entries apply to both the [desktop app](desktop/index.md) and the TUI unless an entry names one client.

This page covers logs, the daemon, upgrades, panes, copy and paste, configuration, remotes and the desktop app. Agent problems have their own pages:

- [Troubleshooting agents, hooks and status](troubleshooting-agents.md): an agent fails to spawn (`claude` not found in `PATH`), a card shows no status, hook errors, Codex, OpenCode and Antigravity notices.
- [Troubleshooting agent input and messages](troubleshooting-messages.md): Shift+Enter sending the message (tmux), editing shortcuts, `input held`, undelivered deck messages, the doorbell and `inbox fetch`.
- [Troubleshooting orchestrations and schedules](troubleshooting-orchestration.md): approvals, `delegate`, `work-done` and `dispatch` errors, saved reports, schedules that do not run or run on the wrong days.

## What the daemon is managing

`dot-agent-deck daemon status` lists each managed agent's pane id, label, directory, orchestration role, status, tool, INBOX and WAKE (`--json` for scripts). It only reads; a missing daemon is reported, not started. [Inspect delivery](orchestration-delivery.md#inspect-delivery) explains INBOX and WAKE.

## Logs and diagnostics

### Enabling Debug Logs

Set `DOT_AGENT_DECK_LOG` to write DOT Deck's debug log to a file:

```bash
DOT_AGENT_DECK_LOG=1 dot-agent-deck                  # default location
DOT_AGENT_DECK_LOG=/tmp/my-debug.log dot-agent-deck  # a path of your choosing
```

`1` or an empty value writes `/tmp/dot-agent-deck.log` on macOS and Linux, or `dot-agent-deck.log` in the temp directory on Windows; any other value is the file path, in a directory that must exist. The file is appended to. If it cannot be opened, the command prints `Warning: failed to open log file <path>: <error>` and runs without logging.

**The daemon is a separate process.** A daemon that `dot-agent-deck` starts inherits the variable; one already running keeps its own logging, so to log the daemon's side (hooks, spawning, delegation) restart it with the variable set ([Recycling the daemon](#recycling-the-daemon)):

```bash
dot-agent-deck daemon stop
DOT_AGENT_DECK_LOG=1 dot-agent-deck
```

**Check it worked:** `grep 'login-shell PATH' /tmp/dot-agent-deck.log` finds the line the daemon writes at startup.

#### The daemon's own log

Without `DOT_AGENT_DECK_LOG`, a daemon writes `daemon-events.log` in its state directory (`~/.local/state/dot-agent-deck/` by default, `%LOCALAPPDATA%\dot-agent-deck\` on Windows), however it was started. There is nothing to turn on. A deck in a Kubernetes cluster has `DOT_AGENT_DECK_LOG` set, so it writes no such file: [read its log with `kubectl logs`](remote-kubernetes-troubleshooting.md#read-the-decks-log). To see why messages waited for an agent:

```bash
grep 'doorbell hold' ~/.local/state/dot-agent-deck/daemon-events.log | tail -20
```

`cause=` names the reason ([what each one means](troubleshooting-messages.md#a-card-says-waiting-for-the-agent-to-fetch-it-send-it-a-prompt)). Other warnings and errors appear with only the place in the code they came from; for their full text, turn on the debug log above. The file holds no message text, prompts or screen contents. At 5 MB it becomes `daemon-events.log.1`, replacing the previous one, so the two together stay under about 10 MB.

#### What the daemon prints

**`daemon.log` is another file**, in the state directory (`~/.local/state/dot-agent-deck/` or `$XDG_STATE_HOME/dot-agent-deck/`; `%LOCALAPPDATA%\dot-agent-deck\` on Windows; `DOT_AGENT_DECK_STATE_DIR` replaces it). It holds what a background daemon prints, such as a crash or [schedules](scheduled-tasks.md)' `[scheduler]` lines. Attach excerpts of these files when you file an issue.

#### With the desktop app

*Applies to the desktop app.*

The app writes no log of its own, and restarting it does not restart the daemon. Start the daemon yourself with logging on:

1. Stop a running daemon: `dot-agent-deck daemon stop`.
2. Run `DOT_AGENT_DECK_LOG=1 dot-agent-deck daemon serve` in a terminal. On macOS without the CLI: `DOT_AGENT_DECK_LOG=1 "/Applications/Agent Deck.app/Contents/MacOS/dot-agent-deck" daemon serve`.
3. Press **Reconnect** in the app within about 30 seconds, before the unused daemon exits.

For a [remote daemon](desktop/daemons.md), do this on its host. A daemon the app starts itself gets the variable only when the app was launched with it (for example `DOT_AGENT_DECK_LOG=1 dot-agent-deck-desktop` from a Linux terminal), not when opened from the Dock, Finder or a menu.

#### Turning the verbosity up

`RUST_LOG` selects what is logged ([`tracing` filter syntax](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html)) and needs `DOT_AGENT_DECK_LOG` too; the daemon must be started with both. Name `dot_agent_deck`, since a bare `RUST_LOG=debug` raises only the dependencies:

```bash
RUST_LOG=dot_agent_deck=debug DOT_AGENT_DECK_LOG=1 dot-agent-deck
RUST_LOG=dot_agent_deck::daemon=debug DOT_AGENT_DECK_LOG=1 dot-agent-deck  # one subsystem
```

### "daemon failed to start within …ms"

```text
daemon failed to start within 15000ms: endpoint <path> never became available. <state dir>/daemon.log holds what the daemon printed, and is empty when it printed nothing. <state dir>/daemon-events.log says when it started, unless DOT_AGENT_DECK_LOG sends its log elsewhere.
```

Usually slow shell startup files: before opening its socket, the daemon runs your login shell (`$SHELL -ilc`) to learn your `PATH`, waiting up to 10 seconds. Run `dot-agent-deck` again (it attaches to a daemon that came up late), time your shell with `time $SHELL -ilc true` and trim what it runs, or run `DOT_AGENT_DECK_LOG=1 dot-agent-deck daemon serve` in the foreground to see its errors.

### "refusing to connect to daemon attach socket"

The file at the named socket path has the wrong owner, type or permissions. Set `DOT_AGENT_DECK_ATTACH_SOCKET` to a path only you can write (under `$XDG_RUNTIME_DIR` or your home) for every process that should reach that daemon.

### "refusing the daemon connection at …: the process listening there runs as uid …"

Another user holds the deck's socket. Set `DOT_AGENT_DECK_SOCKET` and `DOT_AGENT_DECK_ATTACH_SOCKET` to paths in a directory only you can write (`mkdir -m 700 ~/.dad-sock`), export them wherever you start the desktop app, the TUI or the daemon, and check with `dot-agent-deck daemon status`.

## Upgrades and version mismatches

### Recycling the daemon

The daemon outlives the TUI, so a new binary, a changed `PATH` or a new `DOT_AGENT_DECK_*` variable takes effect only in a new daemon:

```bash
dot-agent-deck daemon stop     # or: dot-agent-deck daemon restart
dot-agent-deck                 # starts a fresh daemon
```

The new daemon brings back the agents it can ([What comes back on its own](interrupted-work.md#what-comes-back-on-its-own)). `daemon stop` refuses while agents that would start over or not come back are running, orchestration roles among them (`daemon has N managed agent(s) running; pass --force to terminate them`); `--force` terminates them. In the desktop app, press **Reconnect** afterwards. [Recycling the local daemon](installation.md#recycling-the-local-daemon) has every case.

### Delegate prompts silently no-op after staying on an older daemon

*Applies to the TUI.*

A new TUI attached to a daemon from the previous version can fail silently, for example delegated prompts that never move the orchestration. At startup against another build, the TUI restarts the daemon without asking when no agents run. With agents running it shows `⚠  Daemon version mismatch  (N agent(s) running)` and `[S] restart daemon and continue   [any other key] keep current daemon` (`S` stops them); without a terminal it prints `error: local daemon is build <old> but this TUI is build <new>` and `recover with: dot-agent-deck daemon stop`. To move over, finish your agents and run `dot-agent-deck`, or press `S`.

### "daemon speaks attach protocol vN, but this binary speaks vM"

*Applies to the desktop app and the TUI.*

The new TUI cannot attach to a daemon on an older attach protocol: the prompt says `This binary cannot attach to it`, and declining prints `error: daemon speaks attach protocol vN, but this binary speaks vM`. Use the build that started the daemon, or stop it (`dot-agent-deck daemon stop`, which stops its agents) and relaunch. If the daemon is replaced while a client is open, the desktop app shows **Incompatible daemon** (**Stop daemon** and **Replace daemon** still work), and the TUI's footer says `⚠ Not attaching: daemon speaks attach protocol vN, but this binary speaks vM`. On `dot-agent-deck connect <remote>`, press `S` to restart the remote's daemon, or go back with `dot-agent-deck remote upgrade <remote> --version <old version>`. [When the deck, the app and the hooks are on different releases](upgrading.md#when-the-deck-the-app-and-the-hooks-are-on-different-releases) covers the other pairings.

### An upgrade installed the new release but the daemon still runs the old one

*Applies to the desktop app, the TUI and the CLI.*

The result of `dot-agent-deck remote upgrade <remote>` or the desktop app's **Upgrade** says why. If you kept the daemon because agents were running, upgrade again later and choose **Restart now**. For `… is too old to restart itself` or `… did not answer within 20s`, run `dot-agent-deck connect <remote>`, which restarts or starts the daemon on the host. [When the upgrade cannot restart the daemon](remote-upgrade.md#when-the-upgrade-cannot-restart-the-daemon) lists every result with its fix.

## Panes and the dashboard

Problems typing into an agent's prompt are in [Troubleshooting agent input and messages](troubleshooting-messages.md#typing-into-an-agents-prompt).

### A pane says "disconnected" and ignores what you type

*Applies to the TUI.*

The TUI tried to reconnect and gave up; close the pane and start a new one. `Agent exited on every restart — pane is disconnected. Close it to start over.` means the agent exited at startup three times: run its command in a shell to see why. `Agent is no longer running — pane is disconnected. Close it to start over.` means no agent claimed the pane, as after a daemon restart. To report another case, include the log's `giving up on this pane` line ([Enabling Debug Logs](#enabling-debug-logs)).

### The deck restarted and its agents disappeared

*Applies to the desktop app and the TUI.*

The restarted deck brings back the agents it can and says so, for example `The deck restarted. Back with their conversations, waiting for you: coder. Not brought back: api-fix — see Interrupted work.` Old cards are removed; nothing is deleted. Dismiss the notice with its `×` in the desktop app, or `c` in the TUI's command mode (`a` lists every agent). [Interrupted Work](interrupted-work.md) lists what was left behind and restores an agent's conversation; otherwise start a new agent in the same directory with `claude --resume` or `codex resume`. An orchestration started while the TUI was reconnecting gets no tab in the TUI: quit with **Detach** and start the TUI again.

#### An action says "that agent is gone (the deck restarted)"

You acted on an agent from before the restart (for example through an open confirmation), so nothing was sent. Act on the agents the deck lists now. `the deck did not identify itself, so the action on that agent was not sent`: restart the deck and try again.

### The deck is missing cards — a role or agent I know is running has no card

*Applies to the TUI.*

In the title row, `dot-agent-deck — 7 agent(s)  (↓2)` means two cards are below the window (move with `j`/`k` or enlarge it), and `dot-agent-deck — 3/7 agent(s)` means a filter hides four (clear it with `Esc`). Otherwise compare with `dot-agent-deck daemon status`: a role in neither never started ([a bare command fails to spawn](troubleshooting-agents.md#a-bare-command-like-claude-opencode-pi-codex-or-agy-fails-to-spawn)); a role only `daemon status` lists needs the TUI restarted with **Detach**.

### Keys set in `keybindings.toml` have no effect

*Applies to the TUI.*

The TUI reads `keybindings.toml` at startup and prints each problem as a `keybindings (<path>): …` warning on stderr, before the screen hides it. Invalid TOML is ignored whole; a bad entry keeps its default. Read the warnings with `dot-agent-deck 2>/tmp/dad-keys.txt`, then `grep keybindings /tmp/dad-keys.txt`, and fix them using [Keyboard Shortcuts](keyboard-shortcuts.md).

### A pane does not fill its box, or is cut off, while another app is open on the same agent

An agent has one screen size at a time, set by the client you used last; until one claims focus, the smallest pane wins. Use the client you are looking at or close the other. In tmux, add `set -g focus-events on`. A pane that stays small with no other client open usually means a TUI is still running in another terminal.

### Scrolling back in a pane shows nothing after another client resized the agent

A resize discards the history kept for clients that attach later, since it was drawn for the old size. It fills in again as the agent works.

### An agent has a pull request but no badge

The [pull request badge](session-management.md#pull-request-badge) comes from `gh` on the machine where the agent runs (the remote host for a [remote environment](remote-environments.md)). There, in the agent's directory, check:

1. `gh auth status` says you are logged in to github.com (else `gh auth login`).
2. `git remote get-url origin` is a github.com address.
3. `git branch --show-current` names the pull request's branch, not the default branch.
4. `gh pr list --head "$(git branch --show-current)" --state all` lists the pull request (a fork's does not count).
5. For a merged or closed one, `git rev-parse HEAD` is among `gh pr view <number> --json commits`.

The badge then appears within about a minute; a failed lookup logs `pull request lookup failed`.

### Card borders or right edges look misaligned in the TUI

Your terminal draws "ambiguous-width" characters two columns wide, which the TUI does not support. In iTerm2, clear Settings → Profiles → Text → **Ambiguous characters are double-width**; in GNOME Terminal, set Preferences → profile → Compatibility → **Ambiguous-width characters** to **Narrow**; elsewhere look for "ambiguous" or "East Asian width". Then quit with **Detach** and restart the TUI.

## Copy and paste

*Applies to the TUI.* The desktop app copies straight to your clipboard.

### What the status line says after a copy

- **`Copied to clipboard`**: on the clipboard of the machine the TUI runs on.
- **`Sent to terminal clipboard (OSC 52); if paste is empty, see Troubleshooting`**: no local clipboard (normal over ssh), so the deck asked your terminal; see the next section if paste is empty.
- **`… clipboard write still pending`** or **`Clipboard write not confirmed yet`**: paste to check, and copy again if needed.
- **`Not copied: no clipboard was reachable`**: nothing was copied.

### Paste is empty after "Sent to terminal clipboard (OSC 52)"

Your terminal, or something in between, ignored the request:

- **tmux** passes it on only with `set -g set-clipboard on` in `~/.tmux.conf` (then `tmux source-file ~/.tmux.conf`).
- **iTerm2:** Settings → General → Selection, turn on **Applications in terminal may access clipboard**.
- **kitty, WezTerm, Ghostty, Alacritty, Windows Terminal** accept it by default.
- **Terminal.app, GNOME Terminal** and other VTE terminals may ignore it: use the terminal's own selection, run the TUI locally, or use the desktop app.

### Paste does nothing on macOS

Paste is `Cmd+V`; `Ctrl+V` does not paste.

### Copied text disappears when the TUI exits (Linux)

On X11 and Wayland the copying program holds the text. Paste before quitting, or run a clipboard manager such as Klipper, `cliphist` or `parcellite`.

### The terminal's own selection copies text from two panes at once

`Shift`+drag (`Option` in iTerm2) uses the terminal's selection, which spans the whole window. To copy from one pane, drag without the modifier or use [copy mode](keyboard-shortcuts.md#copy-mode) (`v`).

## Configuration and schedules

### A setting or environment variable has no effect

Restart the TUI after editing `config.toml`, and [recycle the daemon](#recycling-the-daemon) from a shell with the changed `DOT_AGENT_DECK_*` variable. [When a setting does not take effect](configuration.md#when-a-setting-does-not-take-effect) lists other cases.

## Remotes

### An agent on a remote says an image or file "does not exist"

The file is on your laptop and the agent on the remote. Copy it over (`scp ~/Desktop/screenshot.png my-vm:/tmp/`) and give the agent the remote path ([Getting files to the remote](remote-environments.md#getting-files-to-the-remote)).

### A remote will not connect, or an ssh tunnel to it is not working

Check ssh non-interactively, as the deck calls it: `ssh -o BatchMode=yes <user>@<host> true`. If that fails, run a plain `ssh` once to accept the host key (`ssh failed: host key not yet trusted for <target>`) and `ssh-add` a passphrase-protected key ([Failure modes](remote-environments.md#failure-modes)).

Then run `dot-agent-deck remote doctor my-vm`: read-only checks printed as `PASS`, `WARN`, `FAIL` or `UNKNOWN`, naming what to change; exit `0` clear, `1` failed, `2` undetermined. Without a reverse tunnel, `ssh resolved no reverse tunnel` is expected. [Troubleshooting with `remote doctor`](remote-recipes.md#troubleshooting-with-remote-doctor) has examples.

## Desktop app

### "Daemon disconnected" or "Incompatible daemon"

*Applies to the desktop app.*

- **Daemon disconnected**: press **Start daemon** or **Reconnect**, whichever the note offers ([Start a daemon from the app](desktop/daemons.md#start-a-daemon-from-the-app)). A `daemon serve` you start yourself exits after 30 seconds unused; `DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0 dot-agent-deck daemon serve` keeps it up.
- **Incompatible daemon** (`This daemon is older than this app, and the two cannot work together.`): update the older one, with **Upgrade** for a remote daemon or by [recycling](#recycling-the-daemon) a local one, then **Reconnect** ([The Incompatible daemon note](desktop/dashboard.md#the-incompatible-daemon-note)).

## Sections that moved to other pages

These headings moved to other pages; each keeps a pointer here so older links still land.

### Hooks

Moved to [Troubleshooting agents, hooks and status](troubleshooting-agents.md#hooks).

### Spawning agents

Moved to [Troubleshooting agents, hooks and status](troubleshooting-agents.md#spawning-agents).

### Checking that hooks are installed

Moved to [Troubleshooting agents, hooks and status](troubleshooting-agents.md#checking-that-hooks-are-installed).

### A newly installed agent never changes status

Moved to [Troubleshooting agents, hooks and status](troubleshooting-agents.md#a-newly-installed-agent-never-changes-status).

### An Antigravity card shows a sign-in, never shows Needs Input, or shows no detail

Moved to [Troubleshooting agents, hooks and status](troubleshooting-agents.md#an-antigravity-card-shows-a-sign-in-never-shows-needs-input-or-shows-no-detail).

### A hook fails with `not found` and names a path you never typed

Moved to [Troubleshooting agents, hooks and status](troubleshooting-agents.md#a-hook-fails-with-not-found-and-names-a-path-you-never-typed).

### The deck says an agent's hooks run an older dot-agent-deck

Moved to [Troubleshooting agents, hooks and status](troubleshooting-agents.md#the-deck-says-an-agents-hooks-run-an-older-dot-agent-deck).

### An agent's config file cannot be edited

Moved to [Troubleshooting agents, hooks and status](troubleshooting-agents.md#an-agents-config-file-cannot-be-edited).

### A message says not delivered

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#a-message-says-not-delivered).

### A message says delivery uncertain

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#a-message-says-delivery-uncertain).

### A card says a message may not have reached the agent

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#a-card-says-a-message-may-not-have-reached-the-agent).

### A card says the deck integration is out of date, too old, or not connected

Moved to [Troubleshooting agents, hooks and status](troubleshooting-agents.md#a-card-says-the-deck-integration-is-out-of-date-too-old-or-not-connected).

### An OpenCode card says to add --standalone, to install the plugin, or to upgrade

Moved to [Troubleshooting agents, hooks and status](troubleshooting-agents.md#an-opencode-card-says-to-add---standalone-to-install-the-plugin-or-to-upgrade).

### A card says messages may repeat or deck messages are paused

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#a-card-says-messages-may-repeat-or-deck-messages-are-paused).

### Claude Code shows an error from the deck's hook

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#claude-code-shows-an-error-from-the-decks-hook).

### Codex's deck hook or `inbox fetch` shows an error

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#codexs-deck-hook-or-inbox-fetch-shows-an-error).

### An agent finishes an interrupted request before a delegated task

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#an-agent-finishes-an-interrupted-request-before-a-delegated-task).

### An agent shows the doorbell instead of waking

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#an-agent-shows-the-doorbell-instead-of-waking).

### Claude Code's empty input box reads as a draft

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#claude-codes-empty-input-box-reads-as-a-draft).

### A card says `waiting for the agent to fetch it. Send it a prompt.`

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#a-card-says-waiting-for-the-agent-to-fetch-it-send-it-a-prompt).

### The doorbell misbehaves after an agent update

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#the-doorbell-misbehaves-after-an-agent-update).

### An inbox request is refused

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#an-inbox-request-is-refused).

### Codex events not showing

Moved to [Troubleshooting agents, hooks and status](troubleshooting-agents.md#codex-events-not-showing).

### Two Codex panes report as one

Moved to [Troubleshooting agents, hooks and status](troubleshooting-agents.md#two-codex-panes-report-as-one).

### Codex as a role or worker: allow sandbox network access

Moved to [Troubleshooting agents, hooks and status](troubleshooting-agents.md#codex-as-a-role-or-worker-allow-sandbox-network-access).

### Manual Management

Moved to [Troubleshooting agents, hooks and status](troubleshooting-agents.md#manual-management).

### A bare command like `claude`, `opencode`, `pi`, `codex`, `devin` or `agy` fails to spawn

Moved to [Troubleshooting agents, hooks and status](troubleshooting-agents.md#a-bare-command-like-claude-opencode-pi-codex-or-agy-fails-to-spawn).

### Orchestration and delegation

Moved to [Troubleshooting orchestrations and schedules](troubleshooting-orchestration.md).

### An orchestration is not approved

Moved to [Troubleshooting orchestrations and schedules](troubleshooting-orchestration.md#an-orchestration-is-not-approved).

### "DOT_AGENT_DECK_PANE_ID environment variable not set"

Moved to [Troubleshooting orchestrations and schedules](troubleshooting-orchestration.md#dot_agent_deck_pane_id-environment-variable-not-set).

### `work-done`, `dispatch` or `delegate` fails with "refused: … hook capability token"

Moved to [Troubleshooting orchestrations and schedules](troubleshooting-orchestration.md#work-done-dispatch-or-delegate-fails-with-refused--hook-capability-token).

### An agent's card stops updating, and the daemon log says `refused a status event`

Moved to [Troubleshooting agents, hooks and status](troubleshooting-agents.md#an-agents-card-stops-updating-and-the-daemon-log-says-refused-a-status-event).

### An orchestration stops being able to delegate: "the daemon holds no orchestration role for pane …"

Moved to [Troubleshooting orchestrations and schedules](troubleshooting-orchestration.md#an-orchestration-stops-being-able-to-delegate-the-daemon-holds-no-orchestration-role-for-pane-).

### `work-done` is refused, pending or unconfirmed

Moved to [Troubleshooting orchestrations and schedules](troubleshooting-orchestration.md#work-done-is-refused-pending-or-unconfirmed).

### Saved results and reports

Moved to [Troubleshooting orchestrations and schedules](troubleshooting-orchestration.md#saved-results-and-reports).

### The deck stopped taking reports or dispatches

Moved to [Troubleshooting orchestrations and schedules](troubleshooting-orchestration.md#the-deck-stopped-taking-reports-or-dispatches).

### A schedule does not run, or opens the wrong thing

Moved to [Troubleshooting orchestrations and schedules](troubleshooting-orchestration.md#a-schedule-does-not-run-or-opens-the-wrong-thing).

### Shift+Enter or Ctrl+Enter Sends the Message

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#shiftenter-or-ctrlenter-sends-the-message).

### An editing shortcut does nothing in an agent's prompt

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#an-editing-shortcut-does-nothing-in-an-agents-prompt).

### A card says `input held: …`

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#a-card-says-input-held-).

### A Codex agent can hold your typing until it is replaced

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#a-codex-agent-can-hold-your-typing-until-it-is-replaced).

### A Claude Code agent can hold your typing until it restarts

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#a-claude-code-agent-can-hold-your-typing-until-it-restarts).

### Claude Code's input box is never checked

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#claude-codes-input-box-is-never-checked).

### A Codex agent's card names its `editor` directory

Moved to [Troubleshooting agent input and messages](troubleshooting-messages.md#a-codex-agents-card-names-its-editor-directory).
