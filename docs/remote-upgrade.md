# Upgrading a Remote

Upgrading a remote installs a new release of DOT Deck (`dot-agent-deck`) on the host and restarts the host's daemon onto it, asking first when agents are running there. Press **Upgrade** on the remote daemon in the desktop app, or run `dot-agent-deck remote upgrade <name>` on your laptop; `remote upgrade --all` (or `U` in the TUI) upgrades every remote at once.

For registering and connecting to a remote, see [Remote Environments](remote-environments.md).

## Upgrade one remote

```bash
dot-agent-deck remote upgrade my-vm
```

It repeats the install from `remote add` (arch check, install detection, download, version check, `hooks install`), records the new version in the registry, and restarts the host's daemon onto it. The desktop app's **Upgrade** button ([Upgrade a remote daemon](desktop/daemons.md#upgrade-a-remote-daemon)) and answering `y` to the [upgrade offer on connect](#the-upgrade-offer-on-connect) do the same, with the same question.

| Flag | Default | Meaning |
|---|---|---|
| `--version <VERSION>` | this binary's version | Release to install, older or newer. |
| `--no-install` | off | Download nothing; check that the host's binary reports `--version`, update the registry and restart the daemon. Use it after replacing the binary yourself. |
| `--json` | off | Print the result as one JSON object on stdout; progress goes to stderr. |

It prints each step, then the result:

```
Installing the new build on 'my-vm'...
Upgraded remote 'my-vm' to version 0.44.0.
Asking the daemon on 'my-vm' to restart...
Waiting for the new daemon on 'my-vm' to answer...
Restarted the daemon on 'my-vm' onto the new build (was 0.43.0, now 0.44.0).
```

What happens to the running daemon:

- **Nothing running**: it restarts onto the new release without asking.
- **Agents or orchestration roles running**, in a terminal: it lists what the restart would stop and what becomes of each agent ([Before you stop, restart or upgrade](interrupted-work.md#before-you-stop-restart-or-upgrade)), then asks:

  ```
  Restarting the daemon on 'my-vm' onto the new build stops:
    Agents:
      api-refactor (pane 3, in /home/deck/api) — back with its conversation, waiting for you
    Orchestration roles:
      tdd: orchestrator in pane 1 (orchestrator)
  Restart now? [r] / Keep current daemon [K]:
  ```

  `r` restarts now; the new daemon brings back the agents it can. Anything else, including `Enter`, keeps the current daemon with your agents; the new release stays installed. Run the upgrade again when they have finished. A restart before that runs the new release only if the daemon was started from the copy you upgraded, not from the desktop app's own copy. If the list changes while you decide, you are asked again.
- **Agents running, no terminal** (a script, a scheduled job): it installs, keeps the current daemon, and lists what still runs. Run it again from a terminal to choose.
- **No daemon running**: it installs; the next daemon runs the new release.
- **Started by the desktop app on that host**: the app has its own copy of the daemon, which this upgrade does not update. The daemon is restarted onto the release just installed in `~/.local/bin` or Homebrew instead. When agents run, you first choose whether to restart now or keep the current daemon. On macOS, Claude Code may then ask you to log in again ([macOS as a remote host](remote-requirements.md#macos-as-a-remote-host)). Update the app there too, so that both are on the same release.

Once the daemon agrees to restart, starting an agent fails with `the daemon is restarting; start the agent again once it is back`. The command exits non-zero only when a step fails; keeping the current daemon is not a failure.

## Upgrade every remote at once

```bash
dot-agent-deck remote upgrade --all
```

`--all` upgrades every registered remote whose daemon runs an older release than this binary. It checks them all at once and prints one line each (`my-vm: Will be upgraded from 0.43.0 to 0.44.0.`, `build-box: Skipped: already runs 0.44.0.`, `laptop: Failed: it could not be checked: …`). A remote is skipped when its daemon runs this release or newer, is not running, or reports no comparable version; one that cannot be reached fails.

It then upgrades the older remotes one after another, each as `remote upgrade <name>` would: an idle one restarts without a question, a busy one asks for itself, and with no terminal a busy one keeps its daemon. A failure does not stop the others. It ends with a summary:

```
Upgrade all: 1 upgraded, 1 skipped, 1 failed of 3 remote decks.
```

Each remote is **Upgraded**, **Kept running** (installed, old daemon still running), **Skipped** or **Failed**; the command exits non-zero when any failed. With `--json`, stdout holds a `decks` list with each remote's `status` (`upgraded`, `kept`, `skipped` or `failed`) and result. `--version` and `--no-install` cannot be combined with `--all`. The daemon on this machine is not included: the desktop app and the TUI upgrade it when they start.

### In the desktop app and the TUI

**In the desktop app**, the Dashboard's **Upgrade all** button upgrades every remote ([Upgrade all remote daemons](desktop/daemons.md#upgrade-all-remote-daemons)).

**In the TUI**, press `U` (remappable as `upgrade_all_daemons`, [Keyboard Shortcuts](keyboard-shortcuts.md#customizing-keybindings)) to open **Upgrade all daemons**. It shows the same check and asks `Upgrade 2 daemons? …` with **Cancel** selected, so `Enter` alone upgrades nothing; choose **Upgrade**. Each remote's line shows its progress, and **Stop after this daemon** (or `Esc`) finishes the current one and starts no other. A busy remote's question appears in the dialog with **Keep current daemon** selected; when it names more agents than fit, page through them with `PageDown` before **Restart now** works. If you leave the dialog (`Ctrl+C`), press `U` to return; the status bar says `Upgrade all daemons is waiting for your answer. Press U to see it.` when a question arrives.

## When the upgrade cannot restart the daemon

- **`… the running daemon (0.43.0) is too old to restart itself, so it keeps running.`** The new release is installed. Run `dot-agent-deck connect my-vm`: the TUI on the host restarts the old daemon, asking first when agents run (`S` restarts and stops them). Or run `dot-agent-deck daemon restart` on the host (`--force` stops running agents).
- **`Upgrade of 'my-vm' failed while installing the new build: …`** The daemon keeps running; the reason is one of the [`remote add` and `remote upgrade` errors](remote-environments.md#remote-add-and-remote-upgrade-errors). When the summary says `… is installed, but the upgrade stopped before restarting the daemon`, fix what it names and run `remote upgrade` again.
- **`~/.local/bin/dot-agent-deck on the remote was replaced, but the new binary did not pass its version check`**. Run `remote upgrade` again; if it keeps failing, run `~/.local/bin/dot-agent-deck --version` on the host.
- **`Upgrade of 'my-vm' failed while restarting the daemon: …`** The release is installed, nothing was stopped; run `dot-agent-deck remote doctor my-vm`. If the summary says `The daemon that was running may have stopped`, run `dot-agent-deck connect my-vm` to see what runs (it starts a daemon if none does).
- **`… restarted, but the new daemon did not answer within 20s`** If the daemon runs as a systemd service, wait up to 90 seconds first: systemd may still be ending what the agents left running ([When it goes wrong](daemon-service.md#when-it-goes-wrong)). Then run `dot-agent-deck connect my-vm`, or `ssh <host> '~/.local/bin/dot-agent-deck daemon status'`. With a systemd service, check that its unit keeps `Restart=on-failure` and run `systemctl --user restart dot-agent-deck.service` on the host.
- **`… the daemon restarts only onto the copy it was started from. …`** The daemon was started from another copy of DOT Deck than the one just upgraded and cannot be moved off it, usually because it runs as a service that starts that copy. Nothing was stopped. On the host, update the copy the message names (for one inside the desktop app, update the app), then run the upgrade again.
- **`… and it is still the daemon that was asked to restart`** Run `remote upgrade` again, or `dot-agent-deck daemon restart` on the host.
- **`… another restart of it is already in progress.`** Wait for the other restart to finish.
- **`… the remote command did not finish within 45s, so it was stopped`** (100s while restarting). While restarting, the daemon may have restarted anyway: run `dot-agent-deck connect my-vm` and `dot-agent-deck remote doctor my-vm`.
- **`Installed 0.40.0 on 'my-vm'. The daemon was not restarted, because 0.40.0 is too old to restart it from here; …`** You moved to an older release. It is installed and the daemon keeps running; `dot-agent-deck connect my-vm` restarts it onto that release.

## The upgrade offer on connect

When your laptop's version is newer than the host's and stdin is a terminal, `dot-agent-deck connect` asks once:

```
Remote 'my-vm' runs 0.43.0; you have 0.44.0 (2 running agents). Upgrade and connect? [y/N]
```

- `y` runs the same upgrade as `remote upgrade my-vm`, question included, then connects. Anything else connects to the current version.
- If you keep the current daemon and the new release changed the attach protocol, the session ends with `error: daemon speaks attach protocol vN, but this binary speaks vM`, leaving your agents running. To reach them, run `dot-agent-deck remote upgrade my-vm --version <old-version>`, keep the current daemon, and connect again.
- If the install fails, `connect` warns and connects to the existing install. A version difference never blocks `connect`.

Without the offer, the TUI on the host finds a daemon from a different build at the next `connect`: with nothing running it restarts it onto the new version; with agents running it asks, and `S` restarts (stopping them).

## Hosts where Homebrew installed the deck

`remote add` and `remote upgrade` first look for a Homebrew formula on the host, `dot-agent-deck` or `dot-agent-deck-beta`, on `PATH` or under `/opt/homebrew`, `/usr/local` or `/home/linuxbrew/.linuxbrew`. When one owns the install:

- Nothing is downloaded. The registry records `homebrew` and `<prefix>/bin/dot-agent-deck`, which `connect`, `remote doctor` and `hooks install` run.
- `remote add` registers the version Homebrew reports, and says so if it differs from `--version`.
- `remote upgrade` upgrades the formula, which installs the tap's latest release, so `--version` is not honoured; it records and reports the version that landed.
- With `--no-install`, the Homebrew install must report exactly `--version`.

If the host also has `~/.local/bin/dot-agent-deck`, the command uses Homebrew's and prints the `ssh … 'rm ~/.local/bin/dot-agent-deck'` command to remove the other; remove it, because an older client runs that path. When an entry has no recorded path and `~/.local/bin/dot-agent-deck` is gone, `connect` and the desktop app find and record the Homebrew binary.
