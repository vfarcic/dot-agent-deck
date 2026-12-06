# Troubleshooting

DOT Deck (`dot-agent-deck`) troubleshooting starts from what you see, says what causes it, and gives the commands that fix it. Start with `dot-agent-deck daemon status` and a debug log (`DOT_AGENT_DECK_LOG=1 dot-agent-deck`). Entries apply to both the [desktop app](desktop/index.md) and the TUI unless an entry names one client.

This page covers logs, the daemon, upgrades, panes and the dashboard, copy and paste, configuration, remotes and the desktop app. Agent problems have pages of their own:

- [Troubleshooting agents, hooks and status](troubleshooting-agents.md): an agent pane fails to spawn (a bare `claude`, `codex` or `opencode` not found in `PATH`), its card shows no status or detail, hook errors, and the Codex, OpenCode and Antigravity notices.
- [Troubleshooting agent input and messages](troubleshooting-messages.md): Shift+Enter or Ctrl+Enter sending the message instead of a new line (tmux and other terminals), editing shortcuts in an agent's prompt, `input held`, deck messages that are not delivered, the doorbell and `inbox fetch`.
- [Troubleshooting orchestrations and schedules](troubleshooting-orchestration.md): approvals, `delegate`, `work-done`, `ack` and `dispatch` errors, saved reports, and schedules that do not run, run on the wrong days, or open the wrong thing.

## What the daemon is managing

```bash
dot-agent-deck daemon status
```

`daemon status` prints each managed agent's pane id, label, working directory, orchestration role, status, active tool and inbox. It only reads: it reports a missing or unreachable daemon instead of starting one. Add `--json` for machine-readable output.

| Column | What it shows |
| --- | --- |
| INBOX | the messages waiting for the agent and those it has taken but not yet acknowledged (`2q 1f`), or `-` when there are none |
| WAKE `native` | the agent's own hooks, plugin or extension take a new message |
| WAKE `turn-end` | the agent takes a new message at the end of its turn |
| WAKE `doorbell` | the deck types a one-line notice into the pane once the agent is idle |
| WAKE `none` | nothing delivers a new message until the agent is sent a prompt: there is no native wake, and the deck won't ring the doorbell, because the agent hasn't reported an idle moment or the deck doesn't type into that agent or its version |

## Logs and diagnostics

### Enabling Debug Logs

Set `DOT_AGENT_DECK_LOG` to write DOT Deck's debug log to a file:

```bash
# Default location
DOT_AGENT_DECK_LOG=1 dot-agent-deck

# A path of your choosing
DOT_AGENT_DECK_LOG=/tmp/my-debug.log dot-agent-deck
```

| Value of `DOT_AGENT_DECK_LOG` | Where the log goes |
| --- | --- |
| unset | no log file |
| `1` or empty | `/tmp/dot-agent-deck.log` on macOS and Linux; `dot-agent-deck.log` in the system temp directory (the one `%TMP%`/`%TEMP%` names) on Windows |
| anything else | that path, used as given |

The file is appended to, never truncated. If it cannot be opened, the command prints `Warning: failed to open log file <path>: <error>` on stderr and runs without logging. The deck creates the file but not its parent directory, so point the variable into a directory that exists.

**The variable applies to the process it is set on, and the daemon is a separate process.** When `dot-agent-deck` starts the daemon, the daemon inherits the variable and logs to the same file. A daemon that is already running keeps the logging it was started with, so `DOT_AGENT_DECK_LOG=1 dot-agent-deck` then logs only the TUI. To capture the daemon's side (hook events, spawning agents, delegation, orchestration roles), restart the daemon with the variable set:

```bash
dot-agent-deck daemon stop
DOT_AGENT_DECK_LOG=1 dot-agent-deck
```

`daemon stop` refuses while agents that would not come back with their conversation, orchestration roles among them, are live; read [Recycling the daemon](#recycling-the-daemon) before you add `--force`.

**Check it worked:** after the deck starts, `grep 'login-shell PATH' /tmp/dot-agent-deck.log` finds the line the daemon writes at startup (`applied login-shell PATH to the daemon environment`, or `no login-shell PATH captured`). If that line is missing, the daemon was started without the variable.

**`daemon.log` is a second, different file.** A daemon the deck starts in the background writes its standard output and error to `daemon.log` in the deck's state directory:

- `$XDG_STATE_HOME/dot-agent-deck/daemon.log` when `XDG_STATE_HOME` is set, otherwise `~/.local/state/dot-agent-deck/daemon.log`
- `%LOCALAPPDATA%\dot-agent-deck\daemon.log` on Windows
- `DOT_AGENT_DECK_STATE_DIR`, when set, replaces the directory

It holds what the daemon prints rather than logs, such as a crash message or the `[scheduler]` notices [schedules](scheduled-tasks.md) print as they run (a run that failed, a configuration error); without schedules it is often empty. The debug log is the more useful of the two. Attach the relevant excerpts of both when you file an issue. [Configuration](configuration.md) lists the other environment variables.

#### With the desktop app

*Applies to the desktop app.*

The desktop app writes no log file of its own. The log to collect is the **daemon's**, and the daemon has to be started with `DOT_AGENT_DECK_LOG` set; restarting only the app does not turn the log on, because the app does not restart the daemon. The desktop app is built for macOS (Apple Silicon) and Linux (amd64); there is no Windows build.

Start the daemon yourself with logging on, rather than with the app's **Start daemon** (see [How the desktop app gets a daemon](installation.md#how-the-desktop-app-gets-a-daemon)):

1. If a daemon is already running, stop it with `dot-agent-deck daemon stop`. It refuses while agents that would not come back with their conversation are running, so finish or close them first ([Recycling the daemon](#recycling-the-daemon)).
2. Start a daemon with the variable set, in a terminal:

   ```bash
   DOT_AGENT_DECK_LOG=1 dot-agent-deck daemon serve
   ```

   On macOS with no CLI installed, use the app's own copy:

   ```bash
   DOT_AGENT_DECK_LOG=1 "/Applications/Agent Deck.app/Contents/MacOS/dot-agent-deck" daemon serve
   ```

   Starting the TUI instead works too: `DOT_AGENT_DECK_LOG=1 dot-agent-deck`.
3. Press **Reconnect** in the app. A `daemon serve` that nothing connects to exits after about 30 seconds, so reconnect promptly.

The log lands at `/tmp/dot-agent-deck.log` on macOS and Linux, or at the path you gave the variable, and the `login-shell PATH` line confirms that the daemon logs. `RUST_LOG` ([Turning the verbosity up](#turning-the-verbosity-up)) goes on the same command, for example `RUST_LOG=dot_agent_deck=debug DOT_AGENT_DECK_LOG=1 dot-agent-deck daemon serve`. For a [remote daemon](desktop/daemons.md), start it on its host the same way; the log is then on that host.

With the `experimental` flag on, the app can start a daemon itself, with **Start daemon** or **Replace daemon**. That daemon gets the variables only when the app itself was launched with them: on Linux, start the app from a terminal, for example `DOT_AGENT_DECK_LOG=1 dot-agent-deck-desktop`. An app opened from the macOS Dock or Finder, or from a Linux application menu, does not get variables exported in your shell profile, so a daemon it starts has no log; start the daemon yourself as above.

#### Turning the verbosity up

The log records DOT Deck itself at `info` and its dependencies at `error`. `RUST_LOG` changes that, using the [`tracing` filter syntax](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html):

```bash
# Everything the deck logs, at debug
RUST_LOG=dot_agent_deck=debug DOT_AGENT_DECK_LOG=1 dot-agent-deck

# One subsystem, to keep the file readable
RUST_LOG=dot_agent_deck::daemon=debug DOT_AGENT_DECK_LOG=1 dot-agent-deck
```

`RUST_LOG` does nothing on its own: it selects what is logged, and `DOT_AGENT_DECK_LOG` decides whether there is a log file, so set both. `dot_agent_deck=debug` replaces the deck's `info` default; a bare `RUST_LOG=debug` raises the dependencies but leaves the deck at `info`, so name `dot_agent_deck`. The daemon has to be started with `RUST_LOG` set for its side to change.

### "daemon failed to start within …ms"

`dot-agent-deck` exits with:

```text
daemon failed to start within 15000ms: endpoint <path> never became available. For daemon stderr see <state dir>/daemon.log — but note it stays empty unless the daemon was started with DOT_AGENT_DECK_LOG set, so an empty log is not evidence the daemon never ran.
```

The deck started a daemon in the background and gave up waiting for it to open its socket. The most common cause is slow shell startup files: before it opens its socket, the daemon runs your login shell (`$SHELL -ilc`) once to learn your `PATH`, and waits up to 10 seconds for it. The daemon may finish starting after the deck has given up.

1. Run `dot-agent-deck` again. If a daemon came up late, the second run attaches to it.
2. Time your shell: `time $SHELL -ilc true`. If it takes several seconds, trim what your startup files run in non-interactive contexts.
3. If it still fails, run the daemon in the foreground to see its errors: `DOT_AGENT_DECK_LOG=1 dot-agent-deck daemon serve`. Stop it with `Ctrl+C` when you are done.

### "refusing to connect to daemon attach socket"

The deck found a file at its socket path that it does not trust (wrong owner, type or permissions), and refuses to connect to it or remove it. The message names the path. Set `DOT_AGENT_DECK_ATTACH_SOCKET` to a socket path only you can write, for example under `$XDG_RUNTIME_DIR` or your home directory, then run `dot-agent-deck` again. Set the same value for every process that should reach that daemon.

### "refusing the daemon connection at …: the process listening there runs as uid …"

The process listening on the deck's socket belongs to another user, so the deck closed the connection without talking to it; another user on the machine may have bound that path first. Set `DOT_AGENT_DECK_SOCKET` and `DOT_AGENT_DECK_ATTACH_SOCKET` to paths inside a directory only you can write (for example `mkdir -m 700 ~/.dad-sock` and put both sockets there), export them in every shell that starts the TUI, the desktop app or the daemon, and run `dot-agent-deck` again. Check with `dot-agent-deck daemon status`, which should report your daemon.

## Hooks

Moved to [Troubleshooting agents, hooks and status](troubleshooting-agents.md#hooks); its sections are listed under [Sections that moved to other pages](#sections-that-moved-to-other-pages).

## Spawning agents

Moved: see [A bare command like `claude`, `opencode`, `pi`, `codex`, `devin` or `agy` fails to spawn](troubleshooting-agents.md#a-bare-command-like-claude-opencode-pi-codex-devin-or-agy-fails-to-spawn).

## Upgrades and version mismatches

### Recycling the daemon

Several fixes end with a daemon restart. The daemon keeps running when you quit the TUI, so a new binary or a changed `PATH` takes effect only when a new daemon starts.

```bash
dot-agent-deck daemon stop     # or: dot-agent-deck daemon restart
dot-agent-deck                 # starts a fresh daemon on the way in
```

`daemon restart` is the same as `daemon stop`; the next `dot-agent-deck` starts the new daemon, which brings back on its own the agents it can ([Interrupted Work → What comes back on its own](interrupted-work.md#what-comes-back-on-its-own)). Both refuse, naming what blocks them, while the daemon runs agents that would start over or not come back after the restart (`daemon has N managed agent(s) running; pass --force to terminate them`), orchestration roles among them ([An orchestration stops being able to delegate](troubleshooting-orchestration.md#an-orchestration-stops-being-able-to-delegate-the-daemon-holds-no-orchestration-role-for-pane-)). A daemon from a deck version that does not bring teams back refuses while any orchestration role is live. `--force` stops the daemon anyway: it terminates those agents, and escalates to `SIGKILL` if the daemon does not exit in time. Finish or stop the agents you care about first. In the desktop app, press **Reconnect** after the new daemon is up.

### Delegate prompts silently no-op after staying on an older daemon

*Applies to the TUI.*

After you upgrade `dot-agent-deck`, a new TUI can stay attached to a daemon started by the previous version. Features the older daemon does not know about may then not take effect, without an error: for example, delegated prompts appear to be sent but the orchestration does not move.

When the TUI starts and finds a daemon from a different build:

- With **no agents running**, it restarts the daemon onto the new version without asking.
- With **agents running** and an interactive terminal, it shows `⚠  Daemon version mismatch  (N agent(s) running)`, names the agents a restart would stop, each with what becomes of it after the restart, and offers `[S] restart daemon and continue   [any other key] keep current daemon`. Any key other than `S` keeps the older daemon and your agents.
- With **agents running** and no terminal (a script, a CI job, a pipe), it prints `error: local daemon is build <old> but this TUI is build <new>` and `recover with: dot-agent-deck daemon stop`, and exits non-zero.

To move to the new version, finish or stop your agents and run `dot-agent-deck` (it restarts the daemon without asking), or run `dot-agent-deck` and press `S` at the prompt, which stops the running agents. From a script, run `dot-agent-deck daemon stop` (with `--force` if agents must be terminated) and then `dot-agent-deck`. Check with `dot-agent-deck --version` and relaunch: with no mismatch, no prompt appears.

### "daemon speaks attach protocol vN, but this binary speaks vM"

*Applies to the desktop app and the TUI.*

When an upgrade changed the attach protocol, the new TUI cannot attach to the older daemon at all. The mismatch prompt says `This binary cannot attach to it`, and its second option becomes `exit, leaving the daemon running`. Declining (or running without a terminal) prints `error: daemon speaks attach protocol vN, but this binary speaks vM` and exits, leaving the daemon and its agents running. Either attach with the build that started that daemon to keep the agents, or stop it (`dot-agent-deck daemon stop`, which stops the agents too) and relaunch. See [Installation](installation.md) for upgrading.

**If the daemon is replaced by one on another attach protocol while a client is open:**

- **Desktop app:** the daemon shows as **Incompatible daemon** ([Dashboard](desktop/dashboard.md)). The app does not list its agents, follow their activity, start agents on it, or stop, rename, message or answer its agents. An agent's terminal opened against it shows an error ending `Not attaching: the daemon speaks attach protocol vN, but this app speaks vM.`, and an agent pane you had open still closes with its **×**, which closes the view only. A replacement daemon the app would refuse for another reason (a version that could make the app misread what it reports) is refused the same way, with the Dashboard's message, unless you chose **Connect anyway**. **Stop daemon** and **Replace daemon** still reach such a daemon so that you can recover.
- **TUI:** a footer row says `⚠ Not attaching: daemon speaks attach protocol vN, but this binary speaks vM`, with the same two ways out. The TUI does not list, start, stop, rename or message agents on that daemon; after a short retry its panes show as disconnected, and a new agent pane is not started there. `Ctrl+w` on one of those panes or cards still closes it, in the TUI only, and says `Closed this pane here only: the daemon now speaks attach protocol vN, not this deck's vM, so the agent it showed could not be checked or stopped and may still be running`; that agent may still be running under the replaced daemon. The footer goes away once a daemon on the TUI's own protocol answers again.
- **Remote:** the same prompt appears on `dot-agent-deck connect <remote>` when an upgrade that changed the protocol installed the new release but kept the remote's daemon running. Press `S` to restart the remote's daemon (which stops its agents), or return to the version those agents run with `dot-agent-deck remote upgrade <remote> --version <old version>`.

### An upgrade installed the new release but the daemon still runs the old one

*Applies to the desktop app, the TUI and the CLI.*

`dot-agent-deck remote upgrade <remote>`, `connect`'s upgrade offer and the desktop app's **Upgrade** install the new release and then restart the remote's daemon onto it. When the result says the new release is installed but the daemon keeps running, the reason is in the same message:

- **You kept it, or nobody could answer.** Agents or orchestration roles were running, and you chose **Keep current daemon**, or the command ran without a terminal. Upgrade again when they have finished, and choose **Restart now** if you are ready to stop them.
- **`… is too old to restart itself`.** The daemon was started by a release that cannot be asked to restart. Run `dot-agent-deck connect <remote>`: the TUI on the host restarts the older daemon, asking first when agents are running.
- **`… did not answer within 20s`.** The old daemon stopped and the new one did not come up in time. Run `dot-agent-deck connect <remote>`, which starts one. If a systemd user service runs the daemon on the host, systemd normally starts the new one itself; check that the unit keeps `Restart=on-failure` and run `systemctl --user restart dot-agent-deck.service` there. When the message adds `it is still the daemon that was asked to restart`, the old daemon agreed to restart but never stopped: run the upgrade again, or run `dot-agent-deck daemon restart` on the host.
- **`… was replaced, but the new binary did not pass its version check`.** The upgrade failed after the new binary was already in place, so the host no longer has the old one; the message names what it has now, a version or `an unverified build`. The daemon keeps running. Run the upgrade again, and if the check keeps failing, run the binary the message names with `--version` on the host to see what it reports.
- **`… is too old to restart it from here`.** You installed, with `--version`, a release from before the deck could restart a daemon during an upgrade. The daemon keeps running. Run `dot-agent-deck connect <remote>`: the TUI on the host restarts the daemon onto the older release, asking first when agents are running.

[Upgrading a Remote → When the upgrade cannot restart the daemon](remote-upgrade.md#when-the-upgrade-cannot-restart-the-daemon) lists every result with its fix, and [Daemons → Upgrade a remote daemon](desktop/daemons.md#upgrade-a-remote-daemon) shows how the desktop app words them.

## Orchestration and delegation

Moved to [Troubleshooting orchestrations and schedules](troubleshooting-orchestration.md); its sections are listed under [Sections that moved to other pages](#sections-that-moved-to-other-pages).

### Saved results and reports

Moved: see [Saved results and reports](troubleshooting-orchestration.md#saved-results-and-reports).

### The deck stopped taking reports or dispatches

Moved: see [The deck stopped taking reports or dispatches](troubleshooting-orchestration.md#the-deck-stopped-taking-reports-or-dispatches).

## Panes and the dashboard

Problems with what you type into an agent's prompt (Shift+Enter or Ctrl+Enter sends the message, an editing shortcut does nothing, a card says `input held: …`) are in [Troubleshooting agent input and messages](troubleshooting-messages.md#typing-into-an-agents-prompt).

### A pane says "disconnected" and ignores what you type

*Applies to the TUI.*

A pane whose title ends in `— disconnected` is no longer connected to an agent. Its last output stays on screen, and typing into it shows the reason instead of sending anything. Close the pane and start a new one; there is nothing to recover in place.

The TUI gets here only after trying to reconnect. The status message says which case you have:

- **`Agent exited on every restart — pane is disconnected. Close it to start over.`** The agent kept exiting without output (three times in a row). It usually fails at startup: check the command and working directory, and run that command yourself in a shell.
- **`Agent is no longer running — pane is disconnected. Close it to start over.`** No running agent claimed the pane within about 10 seconds. Expected if you stopped the agent or the daemon restarted.

If neither fits, capture a log ([Enabling Debug Logs](#enabling-debug-logs); the TUI's side is enough) and search it for `giving up on this pane`. Its `reason` field is `empty-sessions` (the agent kept exiting), `no-live-agent` (the daemon had no agent for the pane), `daemon-unreachable` (the daemon stopped answering) or `attach-failing` (attaching to the agent kept failing). Include that line and the reconnect attempts before it when you report the problem.

### The deck restarted and its agents disappeared

*Applies to the desktop app and the TUI.*

When the deck restarts, the agents it was running can no longer be reached through it. The restarted deck brings back on its own the ones it can, as new agents under the same names ([Interrupted Work → What comes back on its own](interrupted-work.md#what-comes-back-on-its-own)), and a notice says what happened, for example `The deck restarted. Back with their conversations, waiting for you: coder. Not brought back: api-fix — see Interrupted work.` or `The deck restarted; these agents were stopped: coder (worker in team), api-fix.` The clients remove the old agents' cards and panes (and in the TUI an orchestration tab left with none of its agents). Each agent is named by its card's label, with its role and orchestration when it had them. The notice stays until you dismiss it, and a later restart adds to it.

- **Desktop app:** the notice sits in a corner and lists every agent; close it with its `×`.
- **TUI:** the notice has a row of its own above the footer's buttons. With more than three agents it names the first three and how many more there are. On the dashboard or an orchestration tab, in command mode, press `a` to list every agent and `c` to dismiss the notice; while you are typing in a pane or a field, press `Ctrl+D` to leave the pane or `Esc` to leave the field first, or click `[Agents]` or `[Dismiss]`. A terminal only a few rows tall can leave the notice no room, so make the window taller if you cannot see it.

Removing cards stops nothing and deletes nothing. A dispatched unit's worktree and branch stay on disk. [Interrupted Work](interrupted-work.md) lists what the restart left behind, with the reports nobody received, and lets you reclaim a worktree you no longer need: the TUI shows a row such as `3 interrupted items from before the restart` (open it with `I`), and the desktop app shows a banner in the daemon's section. To pick up the conversation of an agent the deck did not bring back, restore it from the Interrupted work list (`s` in the list, or **Restore** in the desktop app; [Restore an agent](interrupted-work-restore.md)). For an agent that cannot be restored, start a new agent in the same directory with the agent's own resume option: `claude --resume` lists that directory's conversations, `claude --resume <session id>` resumes one directly, and `codex resume` does the same for Codex.

An agent the restarted deck runs in the same pane or under the same name gets a card of its own. A pane that only lost its connection for a moment, while the deck kept running, reconnects to its own agent. **An orchestration started while the TUI was reconnecting gets no tab or role cards in the TUI:** quit the TUI with **Detach**, which keeps the agents running, and start it again. The desktop app shows such an orchestration's agents on its Dashboard.

In a terminal too small for a Quit, Close, Stop or configuration confirmation, `Down`, `Enter` and Stop's `y` do nothing when they would move to or confirm a choice the dialog does not show in full: press `Esc` to cancel, or make the terminal larger. The Schedules manager's delete confirmation, the star prompt and the directory picker do not have this protection yet.

#### An action says "that agent is gone (the deck restarted)"

You acted on an agent from before the restart just before its card or pane was removed, or through something that still held it, such as a confirmation you had already opened or, in the desktop app, a voice command. The action was not sent to the restarted deck, which may run a different agent under the same name or in the same pane. Typing into a TUI pane while it was reconnecting is discarded rather than sent to the new agent, and a refused rename is taken back. Act on the agents the restarted deck lists instead. An orchestration whose cleanup meets a restart names its roles in the cleanup warning with this message.

If an action says `the deck did not identify itself, so the action on that agent was not sent`, the app could not tell whether the deck had restarted since it listed that agent. Restart the deck and try again.

### The deck is missing cards — a role or agent I know is running has no card

*Applies to the TUI.*

Read the deck's title row first:

- **`dot-agent-deck — 7 agent(s)  (↓2)`**: all agents are there, and two cards are below the bottom of the window. `(↑2)` means two are above; both show when you are scrolled into the middle. Move the selection (`j`/`k` by default) or give the terminal more rows.
- **`dot-agent-deck — 3/7 agent(s)`**: a filter is hiding four cards. Clear it with `Esc` (the default `clear_filter` key); `/` starts a new one. See [Keyboard Shortcuts](keyboard-shortcuts.md).

If the title shows neither, the count is the number of agents the TUI knows about; compare it with `dot-agent-deck daemon status`. A role defined in `.dot-agent-deck.toml` that is in neither never started: check its `command` ([a bare command fails to spawn](troubleshooting-agents.md#a-bare-command-like-claude-opencode-pi-codex-devin-or-agy-fails-to-spawn)). A role that `daemon status` lists but the TUI has no card for can belong to an orchestration started while the TUI was reconnecting: quit the TUI with **Detach** and start it again ([The deck restarted and its agents disappeared](#the-deck-restarted-and-its-agents-disappeared)).

### Keys set in `keybindings.toml` have no effect

*Applies to the TUI.*

The TUI reads `keybindings.toml` once, at startup, and prints each problem as a `keybindings (<path>): …` warning on stderr before it takes over the screen, so the warnings are easy to miss. A file that is not valid TOML is ignored as a whole, so every action keeps its default. In a valid file, an entry with a problem keeps its default binding (a binding to `Ctrl+C` instead leaves that action unbound).

1. Restart the TUI after editing the file.
2. To read the warnings, start it with stderr sent to a file, then quit: `dot-agent-deck 2>/tmp/dad-keys.txt`, then `grep keybindings /tmp/dad-keys.txt`.
3. Fix each entry the warnings name, using the key names and actions in [Keyboard Shortcuts](keyboard-shortcuts.md).

### A pane does not fill its box, or is cut off, while another app is open on the same agent

This is expected when two clients show the same agent: an agent has one screen size at a time, and the daemon chooses it.

- **The client you used last decides.** Focusing the desktop app's window, or clicking, scrolling or typing in a TUI, makes that client decide the size of every agent it shows. Where the other client's pane is smaller, the agent is cut off at the right or bottom; where it is larger, the rest of the box stays blank. Using the other client switches the size back. Switching to an unrelated app, such as a browser, changes nothing.
- **Until a client has claimed focus, or when the one that did is not showing this agent, the smallest pane wins** on each axis. The agent grows back when the smaller view goes away: close the other client, or close the agent's pane in the desktop app.
- **A terminal without focus reporting** (tmux without `set -g focus-events on`, for example) cannot tell the TUI it gained focus, so the TUI takes over on your first key press or click.
- **A TUI from an older release never claims focus**, so it shows the agent at the desktop's size while the desktop app has focus. Upgrade the TUI.

If a pane stays smaller than its box with no other client open, check for a `dot-agent-deck` TUI still running in another terminal or tmux window: it counts as a client for as long as it is open.

### Scrolling back in a pane shows nothing after another client resized the agent

When an agent's size changes, the daemon discards the output history it keeps for clients that attach later, because that output was drawn for the old size. A client that attaches or re-attaches after the change gets the correct live screen with no history behind it; a client that was already attached keeps its own scrollback. You see this when you open an agent's pane in the desktop app after the agent was resized, when a pane reconnects, or each time you switch between two clients whose panes differ in size. The history fills back in as the agent keeps working.

### An agent has a pull request but no badge

The pull request badge, on the desktop app's rows and panes and on a TUI card, comes from GitHub's `gh` command, run by the deck on the machine where the agent runs; for a [remote environment](remote-environments.md) that is the remote host. Check, on that machine and in the agent's working directory:

1. **`gh` is installed and signed in:** `gh auth status` says you are logged in to github.com. Install it from [cli.github.com](https://cli.github.com) and run `gh auth login` if not. On a remote host, run both there, for example `ssh <host> gh auth status`.
2. **The repository is on GitHub:** `git remote get-url origin` is a github.com address. A repository whose `origin` is elsewhere, or that has no `origin`, gets no badge.
3. **The agent is on the pull request's branch:** `git branch --show-current` names the branch the pull request was opened from. The default branch (usually `main`), and a checkout of a commit rather than a branch, get no badge.
4. **GitHub has a pull request for that branch:** `gh pr list --head "$(git branch --show-current)" --state all` lists it. A pull request from a fork's branch of the same name gets no badge.
5. **A merged or closed pull request holds the branch's latest commit:** `git rev-parse HEAD` is one of the commits `gh pr view <number> --json commits` lists. Otherwise it belongs to an earlier branch with the same name, or the branch gained commits after it merged, and it gets no badge.

When all of these hold, the badge appears without restarting anything: the deck looks again when the agent finishes its next turn, and otherwise within about a minute. If a lookup fails, the daemon's log ([Enabling Debug Logs](#enabling-debug-logs)) says `pull request lookup failed` with the reason, and the deck tries again a few minutes later.

### Card borders or right edges look misaligned in the TUI

If card and pane borders are broken or shifted, a card's bottom-right corner is painted over, or text in card titles runs into the border, your terminal is probably set to draw "ambiguous-width" characters two columns wide. The deck's border lines and the `·`, `…` and `—` in card titles are such characters, and the TUI expects them to be one column wide. That setting is not supported, so turn it off:

- **iTerm2:** Settings → Profiles → Text, clear **Ambiguous characters are double-width**.
- **GNOME Terminal:** Preferences → your profile → Compatibility, set **Ambiguous-width characters** to **Narrow**.
- **Other terminals:** look for a setting with "ambiguous" or "East Asian width" in its name.

If the borders are still off, quit the TUI, choosing **Detach** so your agents keep running, and start it again. The desktop app is not affected by this setting.

## Copy and paste

*Applies to the TUI.* The desktop app copies a selection straight to your computer's clipboard, so this section does not apply to it.

### What the status line says after a copy

When you copy text from a pane, by dragging across it or with [copy mode](keyboard-shortcuts.md#copy-mode), the status line says where it went:

- **`Copied to clipboard`**: the text is on the clipboard of the machine the TUI runs on. The TUI asks your terminal as well, so when that machine is not the one in front of you, the text reaches your own clipboard only if your terminal accepts the request ([Paste is empty after "Sent to terminal clipboard (OSC 52)"](#paste-is-empty-after-sent-to-terminal-clipboard-osc-52)).
- **`Sent to terminal clipboard (OSC 52); if paste is empty, see Troubleshooting`**: the deck could not write a clipboard on the machine it runs on, which is normal over ssh and on a machine with no desktop session, so it asked your terminal to put the text on the clipboard with the OSC 52 escape sequence. Whether the text arrives depends on your terminal ([Paste is empty after "Sent to terminal clipboard (OSC 52)"](#paste-is-empty-after-sent-to-terminal-clipboard-osc-52)).
- **`Sent to terminal clipboard (OSC 52); clipboard write still pending`**: the deck asked your terminal, and the local clipboard had not answered yet. The text may still land there a moment later, so paste to check; if it does not arrive, the OSC 52 entry applies.
- **`Not copied: no clipboard was reachable`**: the deck could write neither a clipboard on its machine nor reach your terminal, so nothing was copied.
- **`Clipboard write not confirmed yet`**: the deck could not reach your terminal, and the local clipboard had not answered yet. Paste to check, and copy again if it did not arrive.

### Paste is empty after "Sent to terminal clipboard (OSC 52)"

Your terminal, or something between it and the deck, ignored the request:

- **iTerm2** honours it once you allow it: Settings → General → Selection, turn on **Applications in terminal may access clipboard**.
- **tmux** passes it on to your terminal only with `set -g set-clipboard on` in `~/.tmux.conf` (then run `tmux source-file ~/.tmux.conf`). Your terminal outside tmux still has to accept it.
- **kitty, WezTerm, Ghostty, Alacritty and Windows Terminal** accept it without a setting in their default configuration.
- **macOS Terminal.app and GNOME Terminal** (and other terminals built on the same VTE library, such as Tilix and Terminator) did not support it when this page was written, and older Konsole releases ignore it too. In these, use the terminal's own selection ([The terminal's own selection copies text from two panes at once](#the-terminals-own-selection-copies-text-from-two-panes-at-once)), run the TUI on the machine you are sitting at, or use the desktop app.

To check, copy something and paste it into another application. If it still does not arrive, try once outside tmux or screen, to see which layer drops it.

### Paste does nothing on macOS

On macOS, paste is `Cmd+V`. `Ctrl+V` is a different key there and does not paste the clipboard.

### Copied text disappears when the TUI exits (Linux)

On Linux with X11 or Wayland, the program that copied the text keeps it until something else takes it over, so without a clipboard manager, text you copied in the TUI can be gone once you quit it. Paste it before you quit, or run a clipboard manager, such as KDE Plasma's Klipper, `cliphist` or `clipman` on Wayland, or `parcellite` on X11.

### The terminal's own selection copies text from two panes at once

Many terminals let you select with the terminal itself while the TUI is running, usually by holding `Shift` while you drag (`Option` in iTerm2). That selection is the terminal's, so it runs across the whole width of the window, borders and neighbouring panes included. It copies with your terminal's own copy key and works when OSC 52 does not. To copy text from one pane only, drag without the modifier key, or use [copy mode](keyboard-shortcuts.md#copy-mode) (`v` in command mode) when the mouse does not reach the deck.

## Configuration and schedules

### A setting or environment variable has no effect

The TUI reads `config.toml` only when it starts, and the daemon keeps the environment it was started with. A changed `config.toml` needs a TUI restart, and an exported `DOT_AGENT_DECK_*` variable that the daemon reads needs a daemon restart ([Recycling the daemon](#recycling-the-daemon)) from a shell that has the variable. [Configuration › When a setting does not take effect](configuration.md#when-a-setting-does-not-take-effect) lists the other cases, including a desktop app that offers no orchestrations for a directory the TUI handles, and `config set` rewriting the file (it can drop a comment inside a table it manages, and refuses to save over a file that does not parse, so repair such a file by hand first).

### A schedule does not run, or opens the wrong thing

Moved: see [A schedule does not run, or opens the wrong thing](troubleshooting-orchestration.md#a-schedule-does-not-run-or-opens-the-wrong-thing).

## Remotes

### An agent on a remote says an image or file "does not exist"

You are connected to a [remote environment](remote-environments.md), you drag a screenshot onto your terminal (or paste one with `Ctrl+V` / `Cmd+V`), and the agent says the file is not there. The agent runs on the remote and the file is on your laptop: dragging inserts a laptop path, and pasting reads the remote's clipboard. Copy the file to the remote first, then give the agent the remote path:

```bash
scp ~/Desktop/screenshot.png my-vm:/tmp/
```

See [Remote Environments › Getting files to the remote](remote-environments.md#getting-files-to-the-remote).

### A remote will not connect, or an ssh tunnel to it is not working

First check plain ssh the way the deck calls it, non-interactively, so it cannot answer a host-key or passphrase prompt:

```bash
ssh -o BatchMode=yes <user>@<host> true
```

If that fails, fix ssh first: run a plain `ssh <user>@<host>` once to accept a new host key (`remote add` fails with `ssh failed: host key not yet trusted for <target>` until you do), and add a passphrase-protected key to your agent with `ssh-add <key>`. [Remote Environments › Failure modes](remote-environments.md#failure-modes) lists each message `connect`, `remote add` and `remote upgrade` print, with its fix.

When plain ssh works, run the diagnosis for that remote:

```bash
dot-agent-deck remote doctor my-vm
```

It runs read-only checks (ssh reachability and authentication, whether the deck is installed on the remote, the forwards `ssh -G` resolved, the remote sshd's `AllowTcpForwarding` and `ClientAliveInterval` from `sshd -T`, and whether a configured forward is bound) and prints each as `PASS`, `WARN`, `FAIL` or `UNKNOWN`, naming the setting and file to change. It changes nothing, locally or on the remote.

| Exit code | Meaning |
| --- | --- |
| `0` | every check is clear |
| `1` | a check failed |
| `2` | a check could not be determined |

On a remote with no reverse tunnel configured, `remote doctor` exits `1` because its `RemoteForward` check fails with `ssh resolved no reverse tunnel`; that is expected, and for such a remote `HostReachable`, `RemoteBinary` and `ProtocolCompatible` are the checks that say whether it works.

It tells apart two causes whose ssh error messages are identical: `AllowTcpForwarding no` on the remote and a local port collision. [Remote Recipes › Troubleshooting with `remote doctor`](remote-recipes.md#troubleshooting-with-remote-doctor) has example output of each.

## Desktop app

### "Daemon disconnected" or "Incompatible daemon"

*Applies to the desktop app.*

- **Daemon disconnected**: the app is not connected to that daemon, and the sentence under the title says why. When it says no daemon is running there, press **Start daemon**; otherwise press **Reconnect**. [Daemons → Start a daemon from the app](desktop/daemons.md#start-a-daemon-from-the-app) lists what a failed start says. A daemon started on its own with `dot-agent-deck daemon serve` exits after 30 seconds with no clients, agents or pending schedules; to keep it up while you start the app, run `DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0 dot-agent-deck daemon serve`.
- **Incompatible daemon** (for example `This daemon is older than this app, and the two cannot work together.`): the daemon and the app are different versions, usually after upgrading one of them, and the message says which one is older. Update that one and press **Reconnect**:
  - For a remote daemon older than the app, press **Upgrade** in the message, which installs the app's version there and restarts the daemon, asking before it stops a running agent ([Daemons → Upgrade a remote daemon](desktop/daemons.md#upgrade-a-remote-daemon)).
  - For a local daemon, [recycle it](#recycling-the-daemon) from the matching binary.

  When the message says the app has not connected because it could misread what the daemon reports, the app also offers **Connect anyway**, which uses the daemon as it is until you quit the app; until then the app also accepts any other daemon it would refuse for that same reason, including one that replaces this daemon later. **Technical details** under the message shows the exact versions. If it still cannot connect, the daemon's card says why and what to do next.

See [Daemons](desktop/daemons.md) for adding and testing daemons in the app.

## Sections that moved to other pages

These headings moved to other pages; each keeps a pointer here so older links still land.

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

Moved to [Troubleshooting agents, hooks and status](troubleshooting-agents.md#a-bare-command-like-claude-opencode-pi-codex-devin-or-agy-fails-to-spawn).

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
