# Desktop App

The desktop app of DOT Deck (`dot-agent-deck`) is a graphical client of the same daemon the TUI talks to. Open it and its **Dashboard** lists your agents; press **New agent** to start one, or click an agent's row to open its terminal.

The daemon owns every agent, whichever client started it: an agent started in the desktop app appears in the TUI, and the reverse. Quitting the app leaves your agents running, as detaching the TUI does.

The desktop app is an **alpha**: its downloads are named `dot-agent-deck-desktop-alpha-*`, are not covered by the CLI's support expectations, and exist for macOS on Apple Silicon (`.dmg`) and Linux amd64 (`.deb`) only. [Installation → Desktop app](../installation.md#desktop-app) says how to install it.

## Before you start: a daemon

When no daemon runs on this machine, the Dashboard's **Local daemon** section says **Daemon disconnected** and `No daemon is running on this machine.` with **Start daemon**: press it and confirm. You can also start one yourself first:

- Run the TUI, `dot-agent-deck`, which starts a daemon if none is running.
- Run `dot-agent-deck daemon serve`. It exits about 30 seconds after it last had a client, an agent or an enabled schedule, so open the app within that window, or run `DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0 dot-agent-deck daemon serve` to keep it up.

**Check it worked:** the **Local daemon** section lists its agents (or **No agents are running yet**), and hovering the counters button shows **DAEMONS** `1/1`. Other states are in [Dashboard → When a daemon is not there](dashboard.md#when-a-daemon-is-not-there).

While connected, the app counts as a client, so the daemon stays up ([Installation → How the desktop app gets a daemon](../installation.md#how-the-desktop-app-gets-a-daemon)). The app uses the TUI's default daemon address; if you run the TUI with `DOT_AGENT_DECK_ATTACH_SOCKET`, launch the app with the same variable.

## What you can do in it

The rail on the left has **Dashboard** and **Settings**; the **Voice** button sits at the bottom of the window.

| Task | Where | Page |
| --- | --- | --- |
| See every agent on one or more daemons | **Dashboard** | [Dashboard](dashboard.md) |
| Open an agent's live terminal | Click its row | [Dashboard → The agent pane](dashboard.md#the-agent-pane) |
| Start an agent, an orchestration, a dispatcher or a schedule-authoring agent | **New agent**, or `Ctrl+N` / `⌘N` | [New Agent](new-agent.md) |
| Read an agent's pull request inside the app | Its pull request badge | [Dashboard → Pull requests](dashboard.md#pull-requests) |
| Have an agent write `.dot-agent-deck.toml` | **Generate config** in its pane | [Dashboard → Generate a config with an agent](dashboard.md#generate-a-config-with-an-agent) |
| Stop an agent or an orchestration | **Close** on a row or group | [Dashboard → Closing agents and orchestrations](dashboard.md#closing-agents-and-orchestrations) |
| Watch, start or upgrade a daemon, here or over ssh | **Settings → Daemons**, the daemon's Dashboard section | [Daemons](daemons.md) |
| Upgrade the app (and the CLI when it is behind) | The rail's upgrade button, or **Upgrade…** on the Dashboard's banner | [Upgrade the app](#upgrade-the-app) |
| Change appearance, zoom or the GitHub sign-in | **Settings** | [Settings](settings.md) |
| Drive the app by voice | **Voice** button | [Voice Control](voice.md) |

## What the TUI has and the desktop app does not

- The [Schedules manager](../scheduled-tasks.md): the app can start a schedule-authoring agent but cannot list, edit or run schedules. Use the TUI or `dot-agent-deck schedule`.
- Filtering with `/`, renaming an agent, and [customising keybindings](../keyboard-shortcuts.md).
- Saving and restoring the workspace, and the quit dialog's **Detach** / **Stop**.
- Installing the deck on a remote machine (`dot-agent-deck remote add`); the app can then [start](daemons.md#start-a-daemon-from-the-app) and [upgrade](daemons.md#upgrade-a-remote-daemon) its daemon.

Desktop-only: one Dashboard over several [daemons](daemons.md), [voice control](voice.md), [agent cards](agent-cards.md) with batches and the **Card actions** editor, and, with the `experimental` flag, [Fleet View](../fleet-view.md).

## Upgrade the app

The app checks for a newer release when it starts, every 6 hours while it runs, and when you return to its window after an hour or more without a check. When the app is behind, an upgrade button (an arrow in a circle) appears at the bottom of the rail, showing for example `DOT Deck (desktop app): update available: v0.47.0 (current: v0.46.0)`, and a banner with **Upgrade…** appears on the Dashboard. Dismissing the banner hides it until a newer release or a restart. After the app has upgraded itself, both say `DOT Deck v<new> is installed. Relaunch to run it.` with **Relaunch…**.

When the app is current but the `dot-agent-deck` CLI (the copy the TUI, your commands and agent hooks run) is behind, the **Local daemon** section offers **Upgrade** instead ([Daemons → Upgrade the CLI and the daemon on this machine](daemons.md#upgrade-the-cli-and-the-daemon-on-this-machine)). The TUI shows the same notice in its footer, and `u` opens its upgrade dialog ([Upgrading → Upgrade from the TUI](../upgrading.md#upgrade-from-the-tui)).

### The upgrade dialog

The dialog, **Upgrade to v<new>**, shows the app's plan: your version, how the app was installed and what upgrading does, including whether build provenance is checked (when the [GitHub CLI](https://cli.github.com/) is installed and logged in; the checksum is always checked). When the CLI is behind too, its plan follows, so one upgrade keeps the app, the CLI and the daemon on one release ([Upgrading → What upgrading does for each install method](../upgrading.md#what-upgrading-does-for-each-install-method)).

1. The dialog asks `Upgrade DOT Deck (desktop app) to v0.47.0?`. **Cancel** has the focus, so `Enter` alone upgrades nothing; press **Upgrade**.
2. It shows **Upgrading…** and carries out exactly the plan shown.
3. When the CLI is behind too, it then asks `Upgrade dot-agent-deck CLI to v0.47.0?` and upgrades it its own way: `brew upgrade` for Homebrew, or a checked download.
4. **Relaunch** restarts the replaced app, which then restarts an older daemon on this machine, asking first when agents run. Otherwise **Close** goes on to an older daemon, asking `Upgrade the daemon on this machine?` first.

A copy the app cannot upgrade (an app in a folder you cannot write, a CLI from Nix, a source build or another system package) shows what to do instead, with a copy button.

### What you see on each outcome

| Copy | What you see | What to do |
| --- | --- | --- |
| The app, `.dmg` in a folder you can write | `Replaced <path> with v<new>. Quit and reopen DOT Deck to run it.` and **Relaunch** | Press **Relaunch**. Your agents keep running. |
| The app, `.dmg` you cannot replace | `Download <link>, open it, and drag Agent Deck.app into <folder>, replacing the old one.` | Do that, then reopen the app. |
| The app, `.deb` | Your system's password prompt, then `Installed v<new>.` and **Relaunch** | Press **Relaunch**. |
| The app, `.deb`, password prompt dismissed or failed | `It was downloaded and checked, but not installed. Install it with:` and a `sudo apt install …` command | Run the command, then reopen the app. |
| The CLI, Homebrew | `` `brew upgrade dot-agent-deck` finished; it now reports v<new>. `` | Nothing. |
| The CLI, Homebrew before the tap has the release | `` … Homebrew's tap does not carry v<new> yet, even after `brew update`. … `` and a command to run | Run the command a little later, or press **Upgrade** again. |
| The CLI, downloaded binary | `Upgraded <path> to v<new>.`, or after a password prompt `Installed v<new>.` | Nothing. |

The CLI's result also says what your agents' hooks call now; restart agents that were already running ([Upgrading → Your agents' hooks after an upgrade](../upgrading.md#your-agents-hooks-after-an-upgrade)). On Linux, a [resource collector](../telemetry-resources.md) beside a downloaded CLI is upgraded with it ([Upgrading → The resource collector after an upgrade](../upgrading.md#the-resource-collector-after-an-upgrade)). Other messages, including an install that did not finish, are in [Upgrading → When an upgrade fails](../upgrading.md#when-an-upgrade-fails). If **Relaunch** fails, quit and reopen the app yourself.

Upgrading does not stop the daemon or its agents. If the Dashboard says **Incompatible daemon** after a restart, see [Installation → Keep the app and the daemon on the same release](../installation.md#keep-the-app-and-the-daemon-on-the-same-release). Remote daemons have their own [**Upgrade**](daemons.md#upgrade-a-remote-daemon).

## The star reminder

About once every 10 launches, the app asks at start, **Enjoying DOT Deck?**, whether you would like to star the `dot-agent-deck` repository (`github.com/vfarcic/dot-agent-deck`). It uses the TUI's star prompt keys:

| Button | Key | What it does |
|---|---|---|
| **Star** | `s` | Opens the repository in your browser and stops the reminder (`Thanks for starring! ⭐`). |
| **Later** | `l` or `Esc` | Asks again after another 10 launches. |
| **Don't ask again** | `d` | Stops the reminder. |

By voice, say "star the repo", "remind me later" or "don't ask again" ([Voice Control → The star reminder](voice-commands.md#the-star-reminder)). The reminder is shared with the TUI on the same machine: launches of either count, and **Star** or **Don't ask again** in either stops it in both. It waits for any other startup dialog, such as an upgrade offer, to close.

## Features behind the `experimental` flag

Some desktop surfaces are hidden unless the `experimental` flag is on, and these pages do not describe them:

- The **Daemons** rail entry and the Dashboard's **Open daemons** button, which lead to a multi-pane screen with its own **Stop**, **Replace daemon**, agent renaming, command palette (`Ctrl+K` / `⌘K`), shortcut sheet (`?`) and output **Reader**.
- The **Projects**, **Orchestrations** and **Agent Profiles** rail entries. **Orchestrations** starts a project's orchestration after the [review of the project's commands](../project-trust.md); **Agent Profiles** edits each role's command and saves it into the project's `.dot-agent-deck.toml` ([Changing a role's command from the desktop app](../project-trust.md#changing-a-roles-command-from-the-desktop-app)).

**How the desktop app reads the flag**: once, at start, from its environment. Set `DOT_AGENT_DECK_EXPERIMENTAL=1`, or set `DOT_AGENT_DECK_FEATURES_CONFIG` to the path of a `.dot-agent-deck.toml` whose `[features]` table sets `experimental = true`; `DOT_AGENT_DECK_EXPERIMENTAL` wins when both are set. The app does not look for `.dot-agent-deck.toml` in any directory. An app launched from the Dock, Finder or a Linux desktop menu does not inherit your shell profile's variables; on Linux, start it from a terminal: `DOT_AGENT_DECK_EXPERIMENTAL=1 dot-agent-deck-desktop`.

## When something goes wrong

- **A daemon section with a title instead of agents:** [Dashboard → When a daemon is not there](dashboard.md#when-a-daemon-is-not-there).
- **A remote daemon will not connect:** press **Test connection** in **Settings → Daemons** ([Daemons → Test connection](daemons.md#test-connection)).
- **The app cannot read its settings file:** [Settings → The settings file](settings.md#the-settings-file).
- **Messages from the app itself** go to standard error; on Linux, run `dot-agent-deck-desktop` from a terminal to see them.
- **A log for a bug report:** start the daemon with logging on ([Troubleshooting → With the desktop app](../troubleshooting.md#with-the-desktop-app)).
