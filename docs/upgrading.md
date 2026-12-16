# Upgrading

Both clients of DOT Deck (`dot-agent-deck`) tell you when a newer release exists, and upgrade each copy on this machine the way it was installed, but only after you confirm. To start, press **Upgrade…** on the desktop app's Dashboard banner, press `u` in the TUI's command mode, or run `dot-agent-deck upgrade` in a terminal. Upgrading does not stop the running daemon or its agents, except for a [Scoop install](#upgrade-a-scoop-install-on-windows); the upgraded desktop app or the next TUI start moves the daemon onto the new release.

## Notice a new release

Both clients check when they start, every 6 hours, and when you come back to their window after an hour or more. If GitHub cannot be reached, nothing is shown.

- **Desktop app**: an upgrade button (an arrow in a circle) at the bottom of the rail, and a Dashboard banner such as `DOT Deck (desktop app): update available: v0.47.0 (current: v0.46.0)` with **Upgrade…**. Either opens the upgrade dialog, which upgrades the app and then, when it is behind too, this machine's CLI ([Desktop App → Upgrade the app](desktop/index.md#upgrade-the-app)). Dismissing the banner hides it until a newer release or a restart. After the app upgrades itself, the notice says `DOT Deck v<new> is installed. Relaunch to run it.` and the dialog offers **Relaunch**.
- **Desktop app, only the CLI, the resource collector or the daemon behind**: no banner; the Dashboard's **Local daemon** section offers **Upgrade**, which upgrades the CLI (or only the [resource collector](#the-resource-collector-after-an-upgrade) beside a current CLI) and restarts an older daemon on this machine ([Desktop App → Daemons → Upgrade the CLI and the daemon on this machine](desktop/daemons.md#upgrade-the-cli-and-the-daemon-on-this-machine)).
- **TUI**: the right end of the footer names the copy that is behind, such as `dot-agent-deck CLI: update available: v0.47.0 (current: v0.46.0) · u to upgrade` or `DOT Deck (desktop app): update available: …`. When the CLI is current but the [resource collector](#the-resource-collector-after-an-upgrade) beside it is behind, it says `Resource collector (dot-agent-deck-collector): update available: …`. Press `u` in command mode, or click the notice. In tmux, coming back to the window is noticed only with `focus-events on`.

## Upgrade from the TUI

Press `u` in command mode (the `open_upgrade` key in [Keyboard Shortcuts](keyboard-shortcuts.md#customizing-keybindings)), or click the footer's notice. The **Upgrade to v<new>** dialog shows the same plan as `dot-agent-deck upgrade`: a section for the desktop app when it is installed here, then one for the CLI, each saying the version, how it was installed, what upgrading does, and whether build provenance will be checked.

1. It asks about one copy at a time, for example `Upgrade dot-agent-deck CLI to v0.47.0?`. **Cancel** is selected; press `Down` (or `j`), then `Enter`, to upgrade. `Esc`, or `Enter` on **Cancel**, closes it; after one copy is upgraded, **Cancel** skips the next.
2. **Upgrade** works once you have scrolled through that copy's whole plan (`PageUp` / `PageDown` or the wheel; the hint says `PageDown to read the whole plan`).
3. While a copy upgrades, its section says **Upgrading…** and the TUI keeps running.
4. After the CLI you are running is upgraded, the result says what your agents' hooks call now ([Your agents' hooks after an upgrade](#your-agents-hooks-after-an-upgrade)) and `Quit the TUI and start it again to run v<new>.`, which the footer then shows until you restart.

A copy the TUI cannot upgrade, such as a Nix or source install, says what to do instead and offers only **Close**. To copy a command the plan shows, select it in your terminal (most terminals need `Shift` held while you drag).

## Upgrade with `dot-agent-deck upgrade`

```bash
dot-agent-deck upgrade           # show what would be done, then ask before each upgrade
dot-agent-deck upgrade --check   # only show what would be done; change nothing
dot-agent-deck upgrade --yes     # upgrade without asking
```

It prints a plan for the desktop app (when installed here) and the CLI, then asks for each copy it can upgrade, for example `Upgrade dot-agent-deck CLI to v0.47.0? [y/N]`. Only `y` or `yes` upgrades.

- In a script (input not a terminal), it upgrades nothing and says to run `dot-agent-deck upgrade --yes`.
- A current copy prints, for example, `dot-agent-deck CLI is up to date (v<version>).`
- It exits non-zero when it cannot look the release up or an upgrade failed.
- `Ctrl+C` during an upgrade stops it, prints `Cancelled.` and upgrades nothing further.

A source build without a version reports a `--version` ending in `+unknown`, gets no upgrade notices, and `dot-agent-deck upgrade` says it does not know which release it is. Install a release, or rebuild with `DAD_VERSION=<x.y.z>` set.

## What upgrading does for each install method

The desktop app's dialog, the TUI's dialog and `dot-agent-deck upgrade` show the same plan.

| Copy | Installed with | What upgrading does |
| --- | --- | --- |
| Desktop app | The `.dmg`, in a folder you can write | Downloads and checks the new `.dmg`, including its signature and notarization, replaces the app, and offers **Relaunch**. |
| Desktop app | The `.dmg`, in a folder you cannot write, or an unsigned app | Gives the download link and says to drag `Agent Deck.app` into that folder. |
| Desktop app | The `.deb` | Downloads and checks it. The desktop app asks for your password (`pkexec`) and installs it; otherwise it shows the `sudo apt install` command to run. `/usr/bin/dot-agent-deck` is upgraded with it. |
| CLI | [Homebrew](installation.md#homebrew-macos--linux) | Runs `brew update`, then `brew upgrade dot-agent-deck` (or `dot-agent-deck-beta`), then checks the new version. |
| CLI | [A downloaded binary](installation.md#download-binary) in a directory you can write, such as `~/.local/bin` | Downloads, checks and replaces it, with a [resource collector](telemetry-resources.md#install-the-collector) in the same directory on Linux. |
| CLI | A downloaded binary in a directory you cannot write, such as `/usr/local/bin` | Downloads and checks it, then shows the `sudo` command that installs it; the desktop app on Linux asks for your password instead. |
| CLI | Scoop, on Windows | Shows the commands to run, because Scoop does not update an app while it is running ([Upgrade a Scoop install on Windows](#upgrade-a-scoop-install-on-windows)). |
| CLI | A downloaded `.exe`, on Windows | Downloads, checks and replaces it, even while the TUI and the daemon run from it. In a folder you cannot write, such as `C:\Program Files`, it shows the `upgrade` command to run in PowerShell opened with **Run as administrator**. |
| CLI | [Nix](installation.md#nix) | Says to update your flake input (`nix flake update`) and rebuild, or run `nix profile upgrade`. |
| CLI | [A source build](installation.md#build-from-source) or another system package | Says to rebuild from the new tag, or to upgrade the package with your package manager. |

Where there is no desktop app for the platform (Linux arm64, macOS Intel, WSL, Windows), only the CLI is upgraded.

**What is checked before anything is replaced.** The download's checksum must match the release's checksum file. When the [GitHub CLI](https://cli.github.com/) is installed and logged in, build provenance is checked too; otherwise the plan says `Build provenance will NOT be checked:` before you confirm. A new CLI must report the release's version before it replaces the old one, and a `sudo` command shown for you to run checks the file's checksum first.

### Upgrade a Scoop install on Windows

The TUI's dialog and `dot-agent-deck upgrade` show these steps for a copy installed with Scoop. Stopping the daemon also stops its agents, so let them finish first ([Interrupted Work → Before you stop, restart or upgrade](interrupted-work.md#before-you-stop-restart-or-upgrade)).

1. Quit the TUI, then run `dot-agent-deck daemon stop`.
2. Run `scoop update dot-agent-deck`. For a machine-wide install, run `scoop update --global dot-agent-deck` in a terminal opened with **Run as administrator**. The dialog and the command show the form that fits your copy, also when Scoop is set up to install somewhere else. If Scoop says the latest version is already installed, run `scoop update` to refresh its buckets, then try again.
3. Start the TUI again with `dot-agent-deck`.

### The old `.exe` after an upgrade on Windows

After a downloaded `.exe` is replaced, the previous version can stay beside it as `dot-agent-deck.old-<id>.exe` while a daemon still runs from it. The deck deletes it at a later start or upgrade. If an upgrade was cut off, for example by a power loss, and `dot-agent-deck.exe` is missing, rename that file back to `dot-agent-deck.exe`.

## Keep the CLI and the desktop app on the same release

The CLI and the desktop app should run the same version. Whichever one you upgrade from offers to upgrade the other, the app first, each through its own install method; that keeps the app, the CLI and the daemon on one release.

- The desktop app looks for `dot-agent-deck` on your login shell's `PATH`, then in `/opt/homebrew/bin`, `/usr/local/bin`, `~/.local/bin` and `/home/linuxbrew/.linuxbrew/bin`.
- The TUI and `dot-agent-deck upgrade` look for the app in `/Applications` and `~/Applications` on macOS, and for the `agent-deck` package on Linux.

Where the other copy cannot be upgraded from the client you are in, the plan shows its command.

## Beta and stable

A CLI from the `dot-agent-deck-beta` Homebrew formula or Scoop manifest, or any copy on a pre-release version (such as `0.47.0-beta.1`), is offered the newest pre-release, and a stable release once it is newer. Other copies follow stable releases only.

`brew upgrade dot-agent-deck-beta` cannot install a stable release. When a newer stable release exists, the plan shows the switch:

```bash
brew uninstall dot-agent-deck-beta && brew install vfarcic/tap/dot-agent-deck
```

The same holds for `scoop update dot-agent-deck-beta`. With the TUI and the daemon stopped, the switch is:

```powershell
scoop uninstall dot-agent-deck-beta
scoop install dot-agent-deck
```

## When an upgrade fails

The error replaces the result and says whether anything changed.

| Message | What to do |
| --- | --- |
| `Cannot check for a newer release: …` or `Cannot download …` | Network or GitHub trouble; nothing changed. Try again later. |
| `… does not match … Nothing was changed.` or `… has no entry for …` | Try again; if it keeps happening, [report it](https://github.com/vfarcic/dot-agent-deck/issues) and do not install the file by hand. |
| `The build provenance of … could not be verified, so nothing was changed.` | Do not install the release by hand; [report it](https://github.com/vfarcic/dot-agent-deck/issues). |
| `The upgrade plan said build provenance would be checked, but it cannot be now: …` | Log in with `gh auth login` and upgrade again. |
| `` `pkexec …` failed: … `` then `It was downloaded and checked, but not installed. Install it with:` | The password prompt was dismissed; run the command shown. |
| `` `pkexec …` failed: … `` saying the install may still be running | Do not start it again: wait a few minutes, then check the version (`<path> --version`, or `dpkg -s agent-deck` for the app). The app offers that copy again after it restarts. |
| `` `pkexec …` failed: … `` saying the file or package may be partly written | The next line says what is installed now. If it is not the new version, run the install command shown; after `WARNING: it matches neither the previous version nor …`, do not run that copy until you reinstall it. |
| `` `brew upgrade …` finished, but dot-agent-deck still reports v<old>, not v<new> `` | The Homebrew tap does not carry the release yet, or `brew update` failed (fix what it names). Run the command shown a little later. |
| `` `…` failed: it did not finish within … and was stopped `` | Try again; if it repeats, run the command shown in a terminal to see where it hangs. |
| A `… cancelled …` message followed by `Cancelled.` | You pressed `Ctrl+C`. A finished step such as `brew upgrade` may have upgraded the copy; run the upgrade again to see the version. If a command `may still be running`, let it finish first. |
| `… could not be replaced (…), and its previous version could not be put back (…). …` | On Windows, rename the file the message names back to `dot-agent-deck.exe`, then upgrade again. |
| `Warning: the release's disk image is still attached …` | Run the `hdiutil detach -force …` command shown, or find the mount with `/usr/bin/hdiutil info`. |
| `An earlier upgrade of this copy did not finish and may still be running, so it is not started again.` | Wait, check the installed version, then restart the app to upgrade again. |
| `The upgrade plan this dialog shows is no longer current, so nothing was changed.` | Close the dialog and open it again. |
| `The download folder … is not safe to use: …` | Remove that folder or make it private to you, then try again. |
| `(A command is left out here, because it contains characters that cannot be shown safely.)` | Upgrade manually from the release page. |
| `WARNING: … was installed, but it is NOT the verified build …` | Do not run it; reinstall from the release page the message names. |

## After upgrading

Relaunch the TUI with `dot-agent-deck`. If the running daemon is on a different build:

- **No agents running**: the daemon is restarted on the new binary without asking.
- **Agents running**: the TUI prints `Daemon version mismatch`, the two builds, and what becomes of each agent after a restart, such as `coder — back with its conversation, waiting for you` ([Interrupted Work → Before you stop, restart or upgrade](interrupted-work.md#before-you-stop-restart-or-upgrade)). Press `S` to restart the daemon, or any other key to attach to the current daemon with your agents intact.
- **Agents running, protocol changed**: the prompt says this binary cannot attach. `S` restarts; any other key exits with `error: daemon speaks attach protocol vN, but this binary speaks vM`, leaving the agents running. Run the binary version the message names to keep working with them.
- **Not in a terminal** (a script): it prints a recovery hint and exits non-zero. Run `dot-agent-deck daemon stop` first ([Recycling the local daemon](installation.md#recycling-the-local-daemon)).

The upgraded desktop app restarts an older daemon on this machine the same way, asking first when agents are running ([Desktop app → Daemons → Upgrade the CLI and the daemon on this machine](desktop/daemons.md#upgrade-the-cli-and-the-daemon-on-this-machine)). If you keep an older daemon, newer features may not work against it ([Troubleshooting → Delegate prompts silently no-op after staying on an older daemon](troubleshooting.md#delegate-prompts-silently-no-op-after-staying-on-an-older-daemon)).

### Your agents' hooks after an upgrade

An upgrade of the CLI from either client or `dot-agent-deck upgrade` runs `dot-agent-deck hooks refresh` from the new copy ([Agent Hooks](agent-hooks.md#install-refresh-or-remove-them-by-hand)), and the result says what the hooks call:

| What the result says | What to do |
|---|---|
| `<agents> hooks now run this copy (v<new>). Restart agents that were already running so they use them.` | Restart agents that were running before the upgrade. |
| `<agent>'s hooks run another copy, <path> (v<version>), which was left as it is.` | Nothing; or run `dot-agent-deck hooks install --agent <agent>` from this copy to move them. |
| `… still run an older copy …`, `… could not be updated: <reason>.` or `… agent hooks could not be checked: <reason>.`, with a command | Fix any reason it names, run the command shown, then restart the affected agents. |
| `Agent hooks were not updated. Once it is installed, update them with:` | Install the CLI with the command above it, then run the `hooks refresh` command. |

If you upgrade the CLI another way (`brew upgrade` or `scoop update` yourself, Nix, a package manager, a manual download, a build), run `dot-agent-deck hooks refresh` from the new copy or start the TUI, then restart agents that were already running.

### The resource collector after an upgrade

When either client or `dot-agent-deck upgrade` upgrades a downloaded CLI on Linux, it also upgrades the [resource collector](telemetry-resources.md) (`dot-agent-deck-collector`) in the CLI's directory, checked the same way, and restarts the `dot-agent-deck-collector.service` user service when it runs that file. Homebrew and Nix upgrade the collector with their package.

When the CLI is already up to date but the collector in its directory is older (for example, the CLI was upgraded by a release that did not upgrade the collector yet, or upgrading the collector failed), the collector is offered on its own:

- **TUI** and **`dot-agent-deck upgrade`**: the notice and the plan read `Resource collector (dot-agent-deck-collector): update available: v<new> (current: v<old>)`, and the question is `Upgrade the resource collector (dot-agent-deck-collector) to v<new>?`.
- **Desktop app**: the Dashboard's **Local daemon** section offers **Upgrade the resource collector on this machine** ([Desktop App → Daemons](desktop/daemons.md#upgrade-the-cli-and-the-daemon-on-this-machine)).

Upgrading it checks the download the same way, restarts the user service when it runs that file, and leaves the CLI and the daemon as they are. The result starts `Upgraded the resource collector at <path> from v<old> to v<new>.`

| What the result says | What to do |
|---|---|
| `A collector that was already running from it keeps running v<old> until you restart it.` | Restart it. |
| `Restarting the dot-agent-deck-collector.service user service failed (…)` | Run `systemctl --user restart dot-agent-deck-collector`. |
| `Downloaded and checked v<new> of the resource collector at <path>, which you cannot write to. Install it with:` | Run the command shown, then restart a running collector. |
| `… is not in the upgraded CLI's folder …` or `… was left as it is: …` | That collector is installed another way; upgrade it that way. |
| `The resource collector at <path> was not upgraded and stays on v<old>: …` | Fix the reason ([When an upgrade fails](#when-an-upgrade-fails)), then upgrade again: the collector is offered on its own once the CLI is up to date. `dot-agent-deck upgrade` exits non-zero. |

## When the deck, the app and the hooks are on different releases

An older part and a newer one can refuse to work together. The usual fix is to bring the older part up to the newer release:

| What is older | What you see | What to do |
|---|---|---|
| The daemon or the desktop app | **Incompatible daemon** on the Dashboard | Update the older one ([Keep the app and the daemon on the same release](installation.md#keep-the-app-and-the-daemon-on-the-same-release)); for a remote daemon, press **Upgrade**. |
| The daemon, compared with the TUI | The mismatch prompt says `This binary cannot attach to it`, or a footer row says `⚠ Not attaching: daemon speaks attach protocol vN, but this binary speaks vM` | Restart the daemon on the new release (`S`), or use the TUI from the daemon's release ([Troubleshooting](troubleshooting.md#daemon-speaks-attach-protocol-vn-but-this-binary-speaks-vm)). |
| The TUI, compared with the daemon | The same refusal | Run the TUI from the daemon's release. |
| The daemon, for on-demand orchestrations | The desktop app refuses every orchestration with `This daemon predates on-demand orchestrations`; the TUI and `dispatch` refuse one that sets `on_demand = true`; `instance list` and `instance close` exit 2 | Restart the daemon on the newer release ([On-demand workers](orchestration-on-demand.md#when-the-daemon-is-older-than-the-mode)); for a remote daemon, press **Upgrade**. |
| The daemon, for Generate config | `This daemon is too old to generate a config. Upgrade the daemon to use Generate config.` | Restart the daemon on the newer release ([After upgrading](#after-upgrading)); for a remote daemon, press **Upgrade**. |
| Claude Code's or Codex's hooks | The card says `this agent's deck hooks run a dot-agent-deck too old for its messages` | Run the command it names, usually `dot-agent-deck hooks install --agent claude-code` or `--agent codex`, then restart the agent ([Troubleshooting](troubleshooting-agents.md#a-card-says-the-deck-integration-is-out-of-date-too-old-or-not-connected)). |
| `dot-agent-deck inbox fetch` | `The deck refused to fetch messages: this dot-agent-deck is older than the deck daemon and can no longer take messages` | Upgrade the `dot-agent-deck` on the agent's `PATH` ([Troubleshooting](troubleshooting-messages.md#codexs-deck-hook-or-inbox-fetch-shows-an-error)). |
| The daemon, compared with Claude Code's hooks | Claude Code shows an error from the deck's hook that the daemon did not answer or did not confirm message receipts; messages wait | Restart the daemon on the hooks' release, or reinstall the hooks with the daemon's release, then restart the agent ([Troubleshooting](troubleshooting-messages.md#claude-code-shows-an-error-from-the-decks-hook)). |
| The daemon, compared with Codex's hooks or `inbox fetch` | Messages wait; `inbox fetch` prints `Could not fetch messages: the deck daemon did not confirm that it can hand them to this dot-agent-deck inbox fetch` | Restart the daemon on the newer release, or run `dot-agent-deck hooks install --agent codex` with the daemon's release, then restart the agent ([Troubleshooting](troubleshooting-messages.md#codexs-deck-hook-or-inbox-fetch-shows-an-error)). |

On a remote host, upgrade the remote deck before connecting to it from a newer desktop app ([Remote Environments](remote-environments.md)).
