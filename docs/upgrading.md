# Upgrading

Both clients of DOT Deck (`dot-agent-deck`) tell you when a newer release exists, and upgrade each copy on this machine the way it was installed, but only after you confirm. To start, press **Upgrade…** on the desktop app's Dashboard banner, press `u` in the TUI's command mode, or run `dot-agent-deck upgrade` in a terminal. Upgrading does not stop the running daemon or its agents; the upgraded desktop app or the next TUI start moves the daemon onto the new release.

## Notice a new release

Both clients check when they start, every 6 hours while they run, and when you come back to their window after an hour or more without a check, such as after the laptop slept. If the check cannot reach GitHub, nothing new is shown, and they try again later. Neither client upgrades anything until you confirm.

- **Desktop app**: when the app is behind, an upgrade button (an arrow in a circle) appears at the bottom of the rail on every screen, and a banner such as `DOT Deck (desktop app): update available: v0.47.0 (current: v0.46.0)` with an **Upgrade…** button appears at the top of the Dashboard. Either opens the upgrade dialog, which upgrades the app and, when this machine's `dot-agent-deck` CLI is behind too, the CLI after it ([Desktop App → Upgrade the app](desktop/index.md#upgrade-the-app)). Dismissing the banner hides it until a newer release appears or the app restarts; the rail button stays. Once the app has upgraded itself, the notice says `DOT Deck v<new> is installed. Relaunch to run it.` until the app restarts, and its dialog offers **Relaunch**.
- **Desktop app, only the CLI or the daemon behind**: the banner and the rail button do not appear. The Dashboard's **Local daemon** section offers **Upgrade** instead, which upgrades the CLI and, when the daemon on this machine is older than the app, restarts it. When the app is behind too, that **Upgrade** leads with the app ([Desktop App → Daemons → Upgrade the CLI and the daemon on this machine](desktop/daemons.md#upgrade-the-cli-and-the-daemon-on-this-machine)).
- **TUI**: when this machine's CLI or desktop app is behind, the right end of the footer shows a notice naming the copy, such as `dot-agent-deck CLI: update available: v0.47.0 (current: v0.46.0) · u to upgrade` or `DOT Deck (desktop app): update available: …`. Press `u` in command mode, or click the notice, to open the upgrade dialog ([Upgrade from the TUI](#upgrade-from-the-tui)). Coming back to the window is noticed when the terminal reports focus changes (in tmux, only with `focus-events on`).

## Upgrade from the TUI

Press `u` in command mode, or click the update notice in the footer, to open a dialog titled **Upgrade to v<new>** (the key can be remapped as `open_upgrade`, see [Keyboard Shortcuts](keyboard-shortcuts.md#customizing-keybindings)). It shows the same plan as `dot-agent-deck upgrade`: a section for the CLI you are running and, when the desktop app is installed on this machine, one for the app above it. Each says which version you have, how that copy was installed, what upgrading it does, and whether the download's build provenance will be checked. **Upgrade** carries out the plan the dialog opened with.

1. The dialog asks about one copy at a time, the desktop app first when it is behind too, for example `Upgrade dot-agent-deck CLI to v0.47.0?`. **Cancel** is selected; press `Down` (or `j`) to select **Upgrade**, then `Enter`. `Enter` on **Cancel**, or `Esc`, closes the dialog having done nothing; after one copy is upgraded, **Cancel** skips the next copy instead.
2. **Upgrade** works once you have scrolled through the whole of that copy's plan. When the plan does not fit, `↑ more` or `↓ more` marks the hidden text and the hint says `PageDown to read the whole plan`; scroll with `PageUp` / `PageDown` or the mouse wheel. In a terminal too small to show any of the plan, the dialog says how many columns and rows it needs and offers only **Close**.
3. While a copy upgrades, its section says **Upgrading…** and the TUI keeps running; `Esc` does not close the dialog until the upgrade finishes.
4. The result appears under that copy's section. After the CLI you are running is upgraded, the result says what your agents' hooks call now ([Your agents' hooks after an upgrade](#your-agents-hooks-after-an-upgrade)) and `Quit the TUI and start it again to run v<new>.`: the TUI you have open still runs the old version, and its footer shows that line in place of the notice until you restart it. A CLI that was only downloaded and checked, because you still have to run its install command, stays on offer.
5. When nothing is left to ask, `Enter` or `Esc` closes the dialog.

A copy that cannot be upgraded from the TUI, such as a CLI installed with Nix or built from source, says what to do instead, and the dialog offers only **Close**. Where the plan shows a command to run, such as the `sudo install` command for a directory you cannot write, select it in your terminal to copy it; most terminals need `Shift` held while you drag, because the TUI uses the mouse.

## Upgrade with `dot-agent-deck upgrade`

```bash
dot-agent-deck upgrade           # show what would be done, then ask before each upgrade
dot-agent-deck upgrade --check   # only show what would be done; change nothing
dot-agent-deck upgrade --yes     # upgrade without asking
```

It prints a plan for the copy you ran, and for the desktop app when one is installed on this machine, the app's first: the version you have, the newest release, how the copy was installed, and what upgrading it does. For each copy it can upgrade itself, it then asks, for example `Upgrade dot-agent-deck CLI to v0.47.0? [y/N]`. Only `y` or `yes` upgrades; anything else prints `Skipped.`.

- When its input is not a terminal (a script), it asks nothing, upgrades nothing, and says to run `dot-agent-deck upgrade --yes`.
- When a copy is already current it prints, for example, `dot-agent-deck CLI is up to date (v<version>).`
- It exits non-zero when it cannot look the release up or an upgrade it attempted failed.
- Ctrl+C while it upgrades a copy cancels that upgrade: it stops the command it is running, such as `brew upgrade`, or the download, prints `Cancelled.` and upgrades nothing further. Ctrl+C at a `[y/N]` question ends it at once.

A copy built from source without a version (no `DAD_VERSION` set and no git tags in the checkout) reports a `--version` ending in `+unknown`. No upgrade is offered for it, neither client shows a notice for it, and `dot-agent-deck upgrade` prints `dot-agent-deck CLI does not know which release it is (it reports v0.1.0+unknown), so no upgrade is offered. Install a release to get upgrade notices.` Install a release, or rebuild with `DAD_VERSION=<x.y.z>` set, to get notices again.

## What upgrading does for each install method

Each copy is upgraded the way it was installed. The desktop app's dialog, the TUI's dialog and `dot-agent-deck upgrade` show the same plan.

| Copy | Installed with | What upgrading does |
| --- | --- | --- |
| Desktop app | The `.dmg`, in `/Applications` or another folder you can write | Downloads the new `.dmg`, checks it, including its signature and notarization, replaces the app, and offers **Relaunch**. |
| Desktop app | The `.dmg`, in a folder you cannot write, or an unsigned app | Changes nothing. It gives the download link and says to drag `Agent Deck.app` into that folder, replacing the old one. |
| Desktop app | The `.deb` | Downloads the new `.deb` and checks it. The desktop app asks for your password and installs it, then offers **Relaunch**, when the system has a graphical password prompt (`pkexec`); otherwise, or when you dismiss the prompt or it fails, it shows the `sudo apt install` command to run. `dot-agent-deck upgrade` and the TUI show that command. The `dot-agent-deck` in `/usr/bin` comes with the package and is upgraded with it. |
| CLI | [Homebrew](installation.md#homebrew-macos--linux) | Runs `brew update`, so a release published in the last few hours is found, then `brew upgrade dot-agent-deck` (or `brew upgrade dot-agent-deck-beta` for the beta formula; see [Beta and stable](#beta-and-stable)), then checks that the CLI now reports the new version. If `brew update` fails, the upgrade still runs `brew upgrade`. If the `brew` the CLI came from cannot be found, it shows the command to run instead. |
| CLI | [A downloaded binary](installation.md#download-binary) in a directory you can write, such as `~/.local/bin` | Downloads the new binary, checks it, and replaces the file in place. On Linux, a [resource collector](telemetry-resources.md#install-the-collector) downloaded from a release into the same directory is upgraded with it ([The resource collector after an upgrade](#the-resource-collector-after-an-upgrade)). |
| CLI | A downloaded binary in a directory you cannot write, such as `/usr/local/bin` | Downloads the new binary and checks it, then shows the command that installs it, which starts with `sudo`. The desktop app on Linux asks for your password instead and installs it, when the system has a graphical password prompt (`pkexec`); if it has none, or you dismiss the prompt, or it fails, the app shows the same command. A resource collector beside it is downloaded and checked too, with the `sudo` command that installs it. |
| CLI | [Nix](installation.md#nix) | Changes nothing. It says to update your flake input (for example `nix flake update`) and rebuild, or run `nix profile upgrade`. |
| CLI | [A source build](installation.md#build-from-source), including `cargo install` and a binary run from `target/` | Changes nothing. It says to check out the new release's tag and rebuild. |
| CLI | Another system package | Changes nothing. It says to upgrade that package with your package manager. |

Where no desktop app exists for the platform (Linux arm64, macOS Intel, WSL), only the CLI is upgraded, and nothing is reported as missing. Inside WSL, the CLI is upgraded the same way as on Linux.

**What is checked before anything is replaced.** The download's checksum must match the release's checksum file, or nothing changes. When the [GitHub CLI](https://cli.github.com/) is installed and logged in, the checksum file's build provenance is also checked; when it is not, the plan says `Build provenance will NOT be checked:` and why, before you confirm, so install and log in to `gh` first if you want that check. A new CLI binary must report the release's version before it replaces the old one. A command shown for you to run starts by checking the downloaded file's checksum again, so `sudo` installs only the checked file.

## Keep the CLI and the desktop app on the same release

The CLI and the desktop app come from the same release and should run the same version. Whichever one you upgrade from also finds the other on this machine and offers to upgrade it, each through its own install method (a Homebrew CLI next to a `.dmg` app is upgraded with `brew upgrade`, for example): the desktop app's banner, rail button and **Local daemon** section offer the app first, then the CLI, and so do the TUI's dialog and `dot-agent-deck upgrade`. Upgrading the app first keeps the app, the CLI and the daemon on one release.

- The desktop app looks for `dot-agent-deck` on your login shell's `PATH`, then in `/opt/homebrew/bin`, `/usr/local/bin`, `~/.local/bin` and `/home/linuxbrew/.linuxbrew/bin`. The copy of the binary inside the app is upgraded with the app.
- The TUI and `dot-agent-deck upgrade` look for the desktop app in `/Applications` and `~/Applications` on macOS, and for the `agent-deck` package on Linux.

A copy counts as installed when it runs and reports its version. Where the other copy cannot be upgraded from the client you are in, the plan shows the command for it instead.

## Beta and stable

A CLI installed from the `dot-agent-deck-beta` formula, or any copy running a pre-release version (such as `0.47.0-beta.1`), follows pre-releases: it is offered the newest pre-release, and a stable release once that is newer than every pre-release. Other copies follow stable releases only. Each copy on the machine follows its own channel, whichever client you upgrade from.

The beta formula receives pre-releases only, so `brew upgrade dot-agent-deck-beta` cannot install a stable release. When a stable release is newer than what the beta formula offers, the plan says so and shows the switch to the stable formula:

```bash
brew uninstall dot-agent-deck-beta && brew install vfarcic/tap/dot-agent-deck
```

## When an upgrade fails

The error is printed in place of the result, and says whether anything changed. The common ones:

| Message | What to do |
| --- | --- |
| `Cannot check for a newer release: …` | The release could not be looked up, usually no network or GitHub refusing the request. Try again later. |
| `Cannot download …` | The download failed. Nothing was changed. Try again. |
| `… does not match … Nothing was changed.` or `… has no entry for …` | The download did not match the release's checksum file. Try again; if it keeps happening, [report it](https://github.com/vfarcic/dot-agent-deck/issues) and do not install the file by hand. |
| `The build provenance of … could not be verified, so nothing was changed.` | `gh attestation verify` refused the release's checksum file. Do not install the release by hand; [report it](https://github.com/vfarcic/dot-agent-deck/issues). |
| `The upgrade plan said build provenance would be checked, but it cannot be now: …` | `gh` was removed or logged out between the plan and the upgrade. Log in with `gh auth login` and run the upgrade again. |
| `` `pkexec …` failed: … `` followed by `It was downloaded and checked, but not installed. Install it with:` | The password prompt was dismissed or refused, so nothing was installed. Run the command shown. |
| `` `pkexec …` failed: … `` followed by `The install did not finish in time and may still be running, …`, `The install was cancelled but could not be stopped and may still be running, …` or `The install's exit could not be read and it may still be running, …` | The install behind the password prompt may still be going, or be stuck. Do not start it again: wait a few minutes, then run the command shown (`<path> --version` for the CLI, `dpkg -s agent-deck` for the app's `.deb`) to see which version is installed. The desktop app does not offer that copy again until you restart the app. |
| `` `pkexec …` failed: … `` followed by `The install did not complete, so … may be partly written.` (or, for the `.deb`, `may be partly installed.`) | The install started and then failed or was stopped. The next line says what is installed now. If it is the new version, there is nothing more to do. Otherwise, or if the file or package is damaged, run the install command shown. After `WARNING: it matches neither the previous version nor …`, do not run that copy until you have reinstalled it. |
| `` `brew upgrade …` finished, but dot-agent-deck still reports v<old>, not v<new>: Homebrew's tap does not carry v<new> yet, even after `brew update`. …`` and a command such as `/opt/homebrew/bin/brew update && /opt/homebrew/bin/brew upgrade dot-agent-deck` | The release is out on GitHub, but the Homebrew formula has not been updated to it yet. Nothing was upgraded; the copy stays on offer. Run the command shown a little later, or upgrade again from the deck. |
| `` `brew upgrade …` finished, but dot-agent-deck still reports v<old>, not v<new>. Homebrew's copy of the tap may predate v<new>, and refreshing it failed: … `` and the command to run | `brew update` could not refresh the tap, usually no network or another tap that cannot be fetched. Nothing was upgraded. Fix what the error names, then run the command shown. |
| `` `…` failed: it did not finish within … and was stopped `` | A command the upgrade ran stopped answering, and the deck stopped it. Try again; if it keeps happening, run the command shown in a terminal to see where it hangs. |
| `` `…` failed: it was cancelled and stopped ``, `` `…` failed: it finished, but the upgrade was cancelled before its result was used ``, `` `…` failed: it was not started, because the upgrade was cancelled `` or `The upgrade was cancelled before it changed the installed copy. Nothing was changed.`, followed by `Cancelled.` | You pressed Ctrl+C (or `dot-agent-deck upgrade` got `SIGTERM`) while it upgraded a copy. A command that had already finished, such as `brew upgrade`, may have upgraded the copy: run the upgrade again when you are ready, and its plan shows which version you have. If it says `it was cancelled and could not be stopped, so it may still be running`, wait for that command to finish before you run the upgrade again. |
| `Warning: the release's disk image is still attached at …` | The Mac app was upgraded (or the upgrade stopped), but the downloaded disk image could not be detached. Run the `hdiutil detach -force …` command shown. |
| `Warning: the release's disk image is still attached, at a folder whose path cannot be shown safely.` | The Mac app was upgraded (or the upgrade stopped), but the downloaded disk image could not be detached, and the folder's name has characters the deck will not put in a command. Run `/usr/bin/hdiutil info`, find the image mounted under the deck's `upgrade` folder, and run `hdiutil detach -force` with its mount point. |
| `An earlier upgrade of this copy did not finish and may still be running, so it is not started again.` | An earlier install of that copy from the desktop app may still be running. Wait for it, check the installed version, then restart the app to upgrade that copy again. |
| `(A command is left out here, because it contains characters that cannot be shown safely.)` | `dot-agent-deck upgrade` would not print a command it would have had to change to show. Upgrade manually from the release page. |
| `The upgrade plan this dialog shows is no longer current, so nothing was changed.` | The desktop app's dialog stayed open across several newer checks. Close it and open it again to see the current plan. |
| `The download folder … is not safe to use: …` | The folder the deck downloads into is not private to you (it is a link, belongs to another user, or others can write to it). Remove it or make it private to you, then try again. |
| `WARNING: … was installed, but it is NOT the verified build …` | The installed file is not the one that was checked. Do not run it; reinstall from the release page the message names. |

## After upgrading

Relaunch the TUI:

```bash
dot-agent-deck
```

Upgrading does not stop a running daemon or its agents. On launch the TUI compares its build with the running daemon's. If they differ:

- **No agents running**: the old daemon is restarted on the new binary without asking.
- **Agents running, TUI in a terminal**: the TUI prints `Daemon version mismatch`, the two builds, and the agents a restart would stop, each with what becomes of it after the restart, such as `coder — back with its conversation, waiting for you` ([Interrupted Work → Before you stop, restart or upgrade](interrupted-work.md#before-you-stop-restart-or-upgrade)). Press `S` to restart the daemon (stopping those agents, which the new daemon then brings back where it can), or any other key to keep the current daemon and attach to it with your agents intact. Upgrade later, when no agents are running.
- **Agents running, protocol changed**: the prompt says this binary cannot attach. `S` restarts as above. Any other key exits with `error: daemon speaks attach protocol vN, but this binary speaks vM` and leaves the daemon and its agents running. To keep working with them, run the binary version the daemon came from (the message names it). To move to the new binary, stop the daemon when you are ready to lose those agents ([Recycling the local daemon](installation.md#recycling-the-local-daemon)).
- **Agents running, TUI not attached to a terminal** (a script or CI): it cannot ask, so it prints a recovery hint to stderr and exits non-zero. Run `dot-agent-deck daemon stop` first, then relaunch.

When the upgraded desktop app finds the daemon on this machine running the older release, it restarts the daemon onto its own version as the TUI does, asking first when agents are running ([Desktop app → Daemons → Upgrade the CLI and the daemon on this machine](desktop/daemons.md#upgrade-the-cli-and-the-daemon-on-this-machine)); if its Dashboard says **Incompatible daemon**, see [Keep the app and the daemon on the same release](installation.md#keep-the-app-and-the-daemon-on-the-same-release).

If you keep an older daemon, features added by the newer release may not work against it; see [Troubleshooting → Delegate prompts silently no-op after staying on an older daemon](troubleshooting.md#delegate-prompts-silently-no-op-after-staying-on-an-older-daemon).

### Your agents' hooks after an upgrade

When the desktop app, the TUI or `dot-agent-deck upgrade` installs a new CLI, it runs `dot-agent-deck hooks refresh` from the new copy ([Agent Hooks](agent-hooks.md#install-refresh-or-remove-them-by-hand)), whether or not the daemon restarts, and the result says what happened:

| What the result says | What it means | What to do |
|---|---|---|
| `<agents> hooks now run this copy (v<new>). Restart agents that were already running so they use them.` | The hooks call the new copy. | Restart agents that were running before the upgrade; agents started from now on use the new hooks. |
| `<agent>'s hooks run another copy, <path> (v<version>), which was left as it is.` | The hooks call another installed copy of the same or a newer release. | Nothing, unless you want them on this copy: then run `dot-agent-deck hooks install --agent <agent>` from it. |
| `<agent>'s hooks still run an older copy, <path> (v<version>).` or `… still run another copy, <path>.`, then `To have them run this copy, run:` and a command | The hooks call a copy the refresh did not replace: an older one, or one whose version it could not read. | Run the command shown, then restart the affected agents. The desktop app's **Copy** button copies it; in the TUI, select it in your terminal. |
| `<agent>'s hooks could not be updated: <reason>.`, then `To have them run this copy, run:` and a command | The refresh could not change that agent's hook settings, for example because the file is not valid JSON, which it left as it was, or cannot be written. | Fix what the reason names, run the command shown, then restart the affected agents. |
| `The CLI was upgraded, but its agent hooks could not be checked: <reason>.` and a `hooks install --agent claude-code` command | The new copy did not answer the refresh. | Run the command shown, then restart the affected agents. For another agent, run `hooks install --agent <agent>` from the new copy. |
| `Agent hooks were not updated. Once it is installed, update them with:` and a `hooks refresh` command | The CLI was only downloaded and checked, not installed. | Install it with the command above that line, then run the `hooks refresh` command. |

The result says nothing about hooks when Homebrew did not reach the new release, or when only the desktop app was upgraded. The copy doing the upgrade runs the refresh, so an upgrade made from a release older than this feature leaves the hooks as they were. If you upgrade the CLI another way (`brew upgrade` yourself, Nix, a package manager, a download you install yourself, or a build), or from such an older release, run `dot-agent-deck hooks refresh` from the new copy, or start the TUI, which updates the hooks the same way when it starts. Either way, restart agents that were already running: they keep the hooks they started with.

### The resource collector after an upgrade

The [resource collector](telemetry-resources.md) (`dot-agent-deck-collector`, Linux only) is a separate program. When the desktop app, the TUI or `dot-agent-deck upgrade` upgrades a CLI that was downloaded from a release, it also looks in the CLI's own directory for the collector, and the plan says so before you confirm. A Homebrew or Nix install upgrades the collector with its package, so for those the result says nothing about it.

The collector moves when the CLI beside it does. An upgrade made from a release older than this feature, or one whose collector step failed, leaves the collector as it was, and once the CLI is current, upgrading again does not come back for it: replace it by hand, the way [Install the collector](telemetry-resources.md#install-the-collector) shows, or let the next release move both.

| What the result says | What it means | What to do |
|---|---|---|
| `Upgraded the resource collector at <path> from v<old> to v<new>, checked the same way.` | The collector beside the CLI was downloaded, checked like the CLI and replaced. | Nothing, unless the next line says a collector keeps running the old version. |
| `Restarted the dot-agent-deck-collector.service user service, so it now runs v<new>.` | The collector's systemd user service was running the replaced file, so it was restarted. | Nothing. |
| `A collector that was already running from it keeps running v<old> until you restart it.` | No user service runs that file, so a collector you started yourself still runs the old version. | Restart it. |
| `The dot-agent-deck-collector.service user service runs <path>, not the upgraded file, so it was not restarted.` | The service runs another collector. | Nothing for this upgrade; that collector is upgraded the way you installed it. |
| `Restarting the dot-agent-deck-collector.service user service failed (…), so it may still run v<old>. Restart it with:` and a command | The new file is in place, but the service did not restart. | Run `systemctl --user restart dot-agent-deck-collector`. |
| `Downloaded and checked v<new> of the resource collector at <path>, which you cannot write to. Install it with:` and a command | The CLI's directory is not yours to write, so the collector was only downloaded and checked. | Run the command shown, which checks the file's checksum before `sudo`, then restart a running collector. |
| `No resource collector (dot-agent-deck-collector) is in <directory>, so none was upgraded.` | There is no collector beside the CLI. The upgrade does not install one. | Nothing, or [install it](telemetry-resources.md#install-the-collector) if you want its figures. |
| `The resource collector first on your PATH, <path>, … is not in the upgraded CLI's folder, so it was left as it is.` | A collector elsewhere, such as a source build or another install method, is not this upgrade's to replace. | Upgrade it the way you installed it. |
| `The resource collector at <path> was left as it is: …` | The file beside the CLI is a link to a collector installed elsewhere, or a system package owns it. | Upgrade it the way you installed it. |
| `The resource collector at <path> already runs v<new>, so it was left as it is.` or `… does not report a release version, so it was left as it is.` | It is already current, or it is a build that does not know its version. | Nothing. |
| `The resource collector at <path> was not upgraded and stays on v<old>: …`, then `Replace it by hand: …` | Its download or a check failed, so the file was left as it was. The CLI's own upgrade still stands. `dot-agent-deck upgrade` exits non-zero. | Fix what the reason names ([When an upgrade fails](#when-an-upgrade-fails)), then replace the collector by hand as the next line says. |

## When the deck, the app and the hooks are on different releases

Some releases change how the deck's parts talk to each other, and then an older part and a newer one refuse to work together rather than misread each other. Each part says so, and the usual fix is to bring the older part up to the newer release:

| What is older | What you see | What to do |
|---|---|---|
| The daemon or the desktop app, compared with the other | **Incompatible daemon** on the Dashboard, saying which of the two is older and that the two cannot work together | Update the older one ([Keep the app and the daemon on the same release](installation.md#keep-the-app-and-the-daemon-on-the-same-release)); for a remote daemon older than the app, press **Upgrade**. |
| The daemon, compared with the TUI | When the TUI starts, the mismatch prompt says `This binary cannot attach to it`; if the daemon is replaced while the TUI is open, a footer row says `⚠ Not attaching: daemon speaks attach protocol vN, but this binary speaks vM` | Restart the daemon on the new release (`S` in the prompt, which stops its agents), or keep using the TUI release the daemon came from. See [Troubleshooting](troubleshooting.md#daemon-speaks-attach-protocol-vn-but-this-binary-speaks-vm). |
| The TUI, compared with the daemon | When the TUI starts, the same refusal, naming the two protocols. An older TUI that was already open when the daemon was replaced may not show it | Quit the older TUI and run the TUI from the daemon's release. |
| The daemon, compared with the desktop app or the TUI, for Generate config | `This daemon is too old to generate a config. Upgrade the daemon to use Generate config.` after you answer **Yes**, and nothing is sent to the agent | Restart the daemon on the newer release when you are ready to stop its agents ([After upgrading](#after-upgrading)); for a remote daemon in the desktop app, press **Upgrade**. See [Quick setup](orchestration.md#quick-setup). |
| Claude Code's or Codex's hooks, compared with the daemon | The agent's card or tile says `this agent's deck hooks run a dot-agent-deck too old for its messages`, with the command to run when the deck knows which agent it is. Hooks from a release before 0.47 still get their messages through the doorbell that asks the agent to run `dot-agent-deck inbox fetch`, as long as the `dot-agent-deck` on the agent's `PATH` is from the daemon's release | Run the command it names, usually `dot-agent-deck hooks install --agent claude-code` or `--agent codex`, then restart the agent. See [A card says the deck integration is out of date, too old, or not connected](troubleshooting-agents.md#a-card-says-the-deck-integration-is-out-of-date-too-old-or-not-connected). |
| `dot-agent-deck inbox fetch`, compared with the daemon | The agent's messages wait. `inbox fetch` prints `The deck refused to fetch messages: this dot-agent-deck is older than the deck daemon and can no longer take messages` where it runs | Upgrade the `dot-agent-deck` on the agent's `PATH`, or run `inbox fetch` with the `dot-agent-deck` the daemon runs. See [Codex's deck hook or `inbox fetch` shows an error](troubleshooting-messages.md#codexs-deck-hook-or-inbox-fetch-shows-an-error). |
| The daemon, compared with Claude Code's hooks | Claude Code shows an error from the deck's hook saying the deck daemon did not answer in time or did not confirm that it serves message receipts, and the agent's messages wait | Restart the daemon on the hooks' release, or run `dot-agent-deck hooks install --agent claude-code` with the release the daemon runs, then restart the agent. See [Claude Code shows an error from the deck's hook](troubleshooting-messages.md#claude-code-shows-an-error-from-the-decks-hook). |
| The daemon, compared with Codex's hooks or `dot-agent-deck inbox fetch` | The agent's messages wait. Codex's deck hook takes none and fails with an error that starts with `dot-agent-deck:`, which Codex may not show you. `inbox fetch` prints `Could not fetch messages: the deck daemon did not confirm that it can hand them to this dot-agent-deck inbox fetch` (or that it did not answer in time): to see it, ask the agent to run `dot-agent-deck inbox fetch` and show you what it prints | Restart the daemon on the newer release, or use the release the daemon runs: `dot-agent-deck hooks install --agent codex` with it for Codex's hooks, then restart the agent. See [Codex's deck hook or `inbox fetch` shows an error](troubleshooting-messages.md#codexs-deck-hook-or-inbox-fetch-shows-an-error). |

On a remote host, upgrade the remote deck before connecting to it from a newer desktop app ([Remote Environments](remote-environments.md)).
