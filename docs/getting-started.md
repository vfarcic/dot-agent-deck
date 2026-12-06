# Getting Started

This page takes you from nothing to one agent running in DOT Deck (`dot-agent-deck`): install it, open the desktop app or run `dot-agent-deck`, and press **New agent** in the desktop app (or `Ctrl+n` in the TUI) to start an agent. It then points to the features you set up next, and each step says how to check that it worked.

## How the pieces fit

- **The daemon** runs in the background and owns the agents: their processes, terminals and statuses. The first `dot-agent-deck` run starts it; you do not start it yourself.
- **The desktop app** (alpha) is a client of that daemon. It covers the dashboard, starting agents, several daemons at once, settings and voice control; see [Desktop app](desktop/index.md). It can start a daemon itself.
- **The TUI** (`dot-agent-deck`) is a terminal client of the same daemon. An agent started from either client shows up in both. Quitting the TUI can leave the agents running.

Each step below gives the desktop app first, then the TUI.

The deck tracks the status of six agents: [Claude Code](https://www.anthropic.com/claude-code) (`claude`), [OpenCode](https://opencode.ai) (`opencode`), [Pi](https://github.com/earendil-works/pi) (`pi`), [Codex](https://github.com/openai/codex) (`codex`), [Devin](https://devin.ai) (`devin`) and Google's [Antigravity CLI](https://antigravity.google/docs/getting-started?tab=cli) (`agy`). A pane can run any other command too, without status tracking. Install and sign in to each agent yourself; for Antigravity, run `agy` once in a terminal outside the deck to finish its first-run screens and sign in ([Agent Hooks → Antigravity CLI](agent-hooks.md#antigravity-cli)).

## Step 1: Install

**Desktop app** (macOS on Apple silicon, Linux amd64): download the `.dmg` or the `.deb` from the [latest release](https://github.com/vfarcic/dot-agent-deck/releases/latest) and install it as [Installation → Desktop app](installation.md#desktop-app) describes. On Linux the `.deb` also installs `dot-agent-deck`, so the TUI comes with it. On macOS the app does not put `dot-agent-deck` on your `PATH`: install the CLI below too if you want the TUI or the `dot-agent-deck` command.

**TUI and CLI, on macOS or Linux with Homebrew:**

```bash
brew tap vfarcic/tap && brew install dot-agent-deck
```

**Linux without Homebrew** (use `arm64` in place of `amd64` on ARM):

```bash
mkdir -p ~/.local/bin
curl -fsSL -o ~/.local/bin/dot-agent-deck \
  https://github.com/vfarcic/dot-agent-deck/releases/latest/download/dot-agent-deck-linux-amd64
chmod +x ~/.local/bin/dot-agent-deck
```

**macOS without Homebrew:** download `dot-agent-deck-darwin-arm64` (Apple silicon) or `dot-agent-deck-darwin-amd64` (Intel) the same way; see [Download Binary](installation.md#download-binary).

**Windows:** native Windows is not supported ([#164](https://github.com/vfarcic/dot-agent-deck/issues/164)). Install [WSL](https://learn.microsoft.com/en-us/windows/wsl/install) and follow the Linux steps inside it.

[Installation](installation.md) has the desktop app's details and the other methods (Nix, building from source).

**Check** (the TUI and the CLI, or the desktop app on Linux, whose `.deb` installs `dot-agent-deck`):

```bash
dot-agent-deck --version    # prints: dot-agent-deck <version>
```

With only the desktop app on macOS, `dot-agent-deck` is not on your `PATH`: check the app in Step 2 instead, and run the app's own copy for the commands below, `"/Applications/Agent Deck.app/Contents/MacOS/dot-agent-deck"`.

If this says `command not found` after the Linux download, add `export PATH="$HOME/.local/bin:$PATH"` to your shell's rc file and open a new shell.

`dot-agent-deck docs` lists the documentation built into this binary, and `dot-agent-deck docs <topic>` prints a page, for example `dot-agent-deck docs orchestration`. That copy matches the installed version. If `dot-agent-deck docs` reports an unrecognized subcommand, the installed version predates it: read the documentation at [deck.devopstoolkit.ai/llms.txt](https://deck.devopstoolkit.ai/llms.txt) instead, which follows the latest release rather than your installed version.

## Step 2: Launch the deck

**Desktop app:** open the app: DOT Deck (`Agent Deck.app`) in Applications on macOS, or **DOT Deck** in your desktop's app menu (`dot-agent-deck-desktop` from a terminal) on Linux. It needs a daemon: if none is running, it says **Daemon disconnected** with **Start daemon**; press **Start daemon** and confirm, or run the TUI below ([How the desktop app gets a daemon](installation.md#how-the-desktop-app-gets-a-daemon)). **Check:** the Dashboard says **No agents are running yet** and offers **New agent**, plus **Add a daemon** while this machine is the only daemon you have added.

**TUI:**

```bash
dot-agent-deck
```

On startup the deck installs its status hooks for the agents it detects (see [Agent Hooks](agent-hooks.md)) and restores your previous workspace, if you had one (see [Resuming Sessions](session-management.md#resuming-sessions)).

**Check:** on a first run the TUI shows an empty dashboard reading `No active agents. Press Ctrl+n to create an agent.`, with a row of buttons along the bottom and a ` COMMAND ` chip at its left.

## Step 3: Start an agent

**Desktop:**

1. Click **New agent** (or press `Ctrl+N` / `⌘N` on the Dashboard).
2. Choose the daemon, browse to a directory and press **Use this directory**.
3. Leave **Mode** on **No mode**, check **Name** and **Command** (pre-filled from `default_command` or your last command), and press **Create agent**. See [Desktop app → New agent](desktop/new-agent.md).

**TUI:**

1. Press `Ctrl+n`. A directory picker opens.
2. Move with `j`/`k` (or the arrow keys), open the highlighted directory with `l` or `Enter`, and go up with `h`. When you are inside the directory the agent should work in, press `Space` to choose it. (`Enter` on a directory with no subdirectories also chooses it.)
3. In the **New Agent** form, leave **Mode** on `No mode` and press `Enter` to move to **Name** (pre-filled from the directory), then `Enter` again to move to **Command**. Type the command, for example `claude`, and press `Enter` to submit. `Tab` / `Shift+Tab` also move between fields, and `Esc` cancels.

**Check:** a row (desktop) or card (TUI) appears for the agent. After you give the agent a prompt, its status moves from **Idle** to **Thinking** or **Working**, in both clients. The desktop app shows one row per agent under its daemon's section, with its status, name and uptime; the TUI shows each agent as a card in a column on the left, with its status, directory and last prompt, beside the focused agent's terminal pane. If the status never changes while the agent visibly works, its hooks are not reaching the daemon; see [Troubleshooting → Hooks](troubleshooting-agents.md#hooks). If the pane shows a `command not found` error for a bare `claude`, `codex` and so on, see [Troubleshooting](troubleshooting-agents.md#a-bare-command-like-claude-opencode-pi-codex-devin-or-agy-fails-to-spawn).

## Step 4: Type into the agent, and come back

**Desktop:** click an agent's row to open its terminal full-window; `Escape` or **Back to dashboard** returns.

**TUI:** the deck has two modes. In **command mode** (the bottom-left chip reads ` COMMAND `) keys drive the deck; in the pane (the chip reads ` TYPING `) keys go to the agent.

- `Ctrl+d` switches between the two.
- In command mode, `j`/`k` select a card, `Enter` or `1`–`9` focus a pane, and `?` shows every shortcut.
- The pane column shows the focused agent's pane at full height; focusing another card shows its pane instead, and `Ctrl+z` gives the pane the whole frame.
- To copy text out of a pane, drag across it; in command mode `v` opens copy mode (the chip reads ` COPY `) to select with the keyboard. See [Copying text](keyboard-shortcuts.md#copying-text).
- Everything is clickable too: the buttons along the bottom carry their shortcuts.

[Keyboard Shortcuts](keyboard-shortcuts.md) lists every key and mouse action.

## Step 5: Close an agent, or quit

- **Close one agent (desktop):** use the stop control on its row (`Close <name> agent`) and confirm with **Close agent**.
- **Close one agent (TUI):** in command mode, select its card and press `Ctrl+w`, then choose **Close**. Inside a pane `Ctrl+w` is the shell's delete-word and closes nothing.
- **Quit the TUI:** in command mode press `Ctrl+c` and choose **Detach** (agents keep running; the next `dot-agent-deck` shows them again) or **Stop** (stops the agents and the daemon).

**Check:** after **Detach**, `dot-agent-deck daemon status` lists your agents with their status. After **Stop**, it prints `daemon status: unavailable (…)` and exits 1.

## How it runs

The daemon outlives the TUI: detach, close the terminal or lose an ssh connection, and the agents keep running. Running `dot-agent-deck` again reattaches. Agents keep running until they exit by themselves or something stops them, for example closing them, quitting with **Stop**, `dot-agent-deck daemon stop --force`, restarting the daemon onto a new binary (the TUI asks first when agents are running; see [Upgrading](upgrading.md)), or the machine shutting down. After a restart of the daemon, other than a reboot, the deck brings back on its own the agents it can, with their conversations where it can ([Interrupted Work](interrupted-work.md#what-comes-back-on-its-own)).

About 30 seconds after the last client disconnects, if no agent is running and no enabled schedule is registered, the daemon exits by itself. `DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS` sets that window in seconds (`0` keeps the daemon up until it is stopped). See [Configuration](configuration.md) for the other settings.

After a reboot or a crash, the daemon stays down until a client starts it: **Start daemon** in the desktop app, or running `dot-agent-deck`. To keep it running on its own, for schedules or for a remote host, run it as a service with `dot-agent-deck daemon install`; see [Run the Daemon as a Service](daemon-service.md).

## Next steps

This page stops at one running agent. Most setups want more than that, so if the goal is larger, continue with the page for it: several agents working together (for example a coder, a reviewer and an orchestrator that hands them work) is [Orchestration](orchestration.md).

| Goal | Where |
|---|---|
| Run a team of agents where one coordinates the others | [Orchestration](orchestration.md). In the TUI, select an agent's card in command mode and press `g` to have that agent draft a `.dot-agent-deck.toml` for its directory. |
| Start isolated background work by asking a dispatcher pane | [Dispatcher Mode](dispatcher-mode.md) |
| Run a prompt on a cron schedule | [Schedules](scheduled-tasks.md) |
| Run agents on another machine over ssh | [Remote Environments](remote-environments.md) |
| Understand what each status means, and resume after a reboot | [Session Management](session-management.md) |
| Set a default command, bells, or other settings | [Configuration](configuration.md) |
| Fix something that is not working | [Troubleshooting](troubleshooting.md) |
