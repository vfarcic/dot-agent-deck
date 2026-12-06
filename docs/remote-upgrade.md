# Upgrading a Remote

Upgrading a remote installs a new release of DOT Deck (`dot-agent-deck`) on the host and restarts the host's daemon onto it, asking first when agents are running there. Run `dot-agent-deck remote upgrade <name>` on your laptop, `remote upgrade --all` (or `U` in the TUI) for every remote at once, or press **Upgrade** on the remote daemon in the desktop app.

For registering and connecting to a remote, see [Remote Environments](remote-environments.md).

## Upgrade one remote

```bash
dot-agent-deck remote upgrade my-vm
```

`remote upgrade` installs the new release on the host and then restarts the host's daemon onto it. The install repeats the one from `remote add` (arch check, install detection, download, version check, `hooks install`) and records the new version and an `upgraded_at` time in the registry. The desktop app's **Upgrade** button ([Daemons → Upgrade a remote daemon](desktop/daemons.md#upgrade-a-remote-daemon)) does the same thing, and so does answering `y` to the [upgrade offer on connect](#the-upgrade-offer-on-connect); all three ask the same question and end with the same result.

| Flag | Default | Meaning |
|---|---|---|
| `--version <VERSION>` | this binary's version | Release to install. Use it to move a host to an older release as well as a newer one. |
| `--no-install` | off | Download nothing; only check that the host's binary reports `--version` and update the registry, then restart the daemon. Use it after replacing the binary on the host yourself. |
| `--json` | off | Print the result as one JSON object on stdout, for scripts. The progress lines go to stderr. |

It prints each step as it goes, then one sentence saying what happened:

```
Installing the new build on 'my-vm'...
Upgraded remote 'my-vm' to version 0.44.0.
Asking the daemon on 'my-vm' to restart...
Waiting for the new daemon on 'my-vm' to answer...
Restarted the daemon on 'my-vm' onto the new build (was 0.43.0, now 0.44.0).
```

What happens to the running daemon depends on what it is running:

- **Nothing running**: the daemon restarts onto the new release without asking.
- **Agents or orchestration roles running**, in a terminal: the command lists every agent and role the restart would stop, each agent with what becomes of it once the new daemon starts ([Interrupted Work → Before you stop, restart or upgrade](interrupted-work.md#before-you-stop-restart-or-upgrade)), then asks.

  ```
  Restarting the daemon on 'my-vm' onto the new build stops:
    Agents:
      api-refactor (pane 3, in /home/deck/api) — back with its conversation, waiting for you
    Orchestration roles:
      tdd: orchestrator in pane 1 (orchestrator)
  Restart now? [r] / Keep current daemon [K]:
  ```

  `r` restarts now and stops exactly what is listed; the new daemon then brings back the agents it can. Anything else, including `Enter`, keeps the current daemon: the new release stays installed, the old daemon keeps running with your agents, and the next time it restarts it runs the new release. If what is running changes while you are deciding, nothing is stopped and you are asked again with the new list.
- **Agents or roles running, and no terminal** (a script, a pipe, a scheduled job): nobody can answer, so the command installs the new release, keeps the current daemon, and lists what is still running, even when every agent would come back with its conversation. Run `remote upgrade` again from a terminal to choose, or once that work has finished.
- **No daemon running**: the command installs and says so; the next daemon to start runs the new release.

Once the daemon has agreed to restart, it starts no new agents: starting one, from any terminal or the desktop app, fails with `the daemon is restarting; start the agent again once it is back`. Start it again once the upgrade has finished. An agent that starts while you are still deciding is added to the list, and you are asked again.

The command exits non-zero only when a step fails. Keeping the current daemon, by your choice or because nobody could answer, is not a failure.

## Upgrade every remote at once

```bash
dot-agent-deck remote upgrade --all
```

`--all`, in place of a name, upgrades every remote on the deck list whose daemon runs an older release than this binary. It first checks all of them at the same time and prints what it found, one line per remote:

```
Checking 3 remote decks…
Checked 3 remote decks: 2 to upgrade.
  my-vm: Will be upgraded from 0.43.0 to 0.44.0.
  build-box: Skipped: already runs 0.44.0.
  laptop: Failed: it could not be checked: Could not reach laptop:22. …
```

A remote is skipped when its daemon already runs this release, runs a newer one, is not running at all, or reports no version it can be compared by. One that cannot be reached is reported as failed and not upgraded.

Then it upgrades the older remotes **one after another**, each exactly as `remote upgrade <name>` would, printing its steps and its result. A remote whose daemon is idle restarts without a question. A remote with agents or orchestration roles running asks the [same question as a single upgrade](#upgrade-one-remote), naming its own agents and roles, so you answer once per remote: `r` restarts that one, anything else keeps it, and the next remote starts either way. With no terminal to ask on, a busy remote is installed and keeps its current daemon. A remote that fails does not stop the others.

It ends with one line per remote:

```
Upgrade all: 1 upgraded, 1 skipped, 1 failed of 3 remote decks.
  my-vm: Upgraded: now runs 0.44.0 (was 0.43.0).
  build-box: Skipped: already runs 0.44.0.
  laptop: Failed: it could not be checked: Could not reach laptop:22. …
```

Every remote gets one of four results: **Upgraded**, **Kept running** (the new release is installed and the old daemon keeps running, by your choice or because nobody could answer), **Skipped**, or **Failed**. The command exits non-zero when any remote failed or could not be checked; upgraded, kept and skipped remotes are not failures.

With `--json`, stdout holds one JSON object with a `decks` list, each entry carrying the remote's name, its `status` (`upgraded`, `kept`, `skipped` or `failed`), the summary line and the full result. `--all` always installs this binary's release, so `--version` and `--no-install` cannot be combined with it. The daemon on this machine is not part of it: the desktop app and the TUI upgrade that one when they start.

### In the desktop app and the TUI

**In the desktop app**, the Dashboard's **Upgrade all** button upgrades every remote at once; see [Daemons → Upgrade all remote daemons](desktop/daemons.md#upgrade-all-remote-daemons).

**In the TUI**, press `U` (remappable as `upgrade_all_daemons`, see [Keyboard Shortcuts](keyboard-shortcuts.md#customizing-keybindings)) to open the **Upgrade all daemons** dialog. It shows the same check, one line per remote, and asks `Upgrade 2 daemons? Each daemon with agents or orchestration roles running asks before it stops any.` with **Cancel** selected, so `Enter` alone upgrades nothing. Choose **Upgrade** to start.

While it runs, each remote's line shows its progress (`Upgrading: installing the new version…`) or `Waiting to be upgraded.`, and **Stop after this daemon** (or `Esc`) lets the remote being upgraded finish and starts no other; the rest read `Not started: you stopped the upgrade before it reached this deck.`

A busy remote's question appears in the dialog, scrolled into view, with **Keep current daemon** selected and **Restart now** below it; `Esc` keeps. When it names more agents than the terminal shows, **Restart now** does nothing until every one of them has been on screen: page through the list with `PageDown`. When it is done, the dialog shows the same one-line-per-remote result, and **Close**.

If you leave the dialog while it runs (`Ctrl+C`), press `U` again to return to it. A question that arrives meanwhile brings the dialog back when the TUI is in command mode, and otherwise the status bar says `Upgrade all daemons is waiting for your answer. Press U to see it.`

## When the upgrade cannot restart the daemon

- **`… the running daemon (0.43.0) is too old to restart itself, so it keeps running.`** The daemon was started by a release that cannot be asked to restart. The new release is installed. To switch, run `dot-agent-deck connect my-vm`: the TUI on the host finds the older daemon and restarts it, without asking when nothing is running, or with a prompt naming the running agents (press `S` to restart and stop them, any other key to keep them). Or run `dot-agent-deck daemon restart` on the host, which refuses while agents are running unless you add `--force`, which stops them. Once the host's daemon runs this release or a later one, it can restart itself.
- **`Upgrade of 'my-vm' failed while installing the new build: …`** The daemon keeps running. The reason is one of the [`remote add` and `remote upgrade` errors](remote-environments.md#remote-add-and-remote-upgrade-errors). When the reason starts with `0.45.0 was installed, but …` (reinstalling the hooks, or recording the new version in the deck list, failed), the new release is already on the host, and the summary says `… is installed, but the upgrade stopped before restarting the daemon`: fix what the reason names and run `dot-agent-deck remote upgrade my-vm` again to finish.
- **`~/.local/bin/dot-agent-deck on the remote was replaced, but the new binary did not pass its version check`** (in the reason of an install failure). The download is already in place, so the old binary is gone, and the summary names what is installed now: the version the check read, or `An unverified build`. Run `dot-agent-deck remote upgrade my-vm` again; if the check keeps failing, run `~/.local/bin/dot-agent-deck --version` on the host (or the Homebrew binary the message names) to see what it reports.
- **`Upgrade of 'my-vm' failed while restarting the daemon: …`** The new release is installed, but the daemon refused to restart onto it, for example because the binary it would restart into is missing or does not answer. Nothing was stopped and the old daemon keeps running. Run `dot-agent-deck remote doctor my-vm` to check the install. If the summary says instead `The daemon that was running may have stopped`, the daemon's answer to the restart request never arrived and the old daemon no longer answers: run `dot-agent-deck connect my-vm` to see what is running now (it starts a daemon if none is).
- **`Upgrade of 'my-vm' failed while checking the restarted daemon: restarted, but the new daemon did not answer within 20s`** The old daemon stopped, and the new one did not come up in time. Run `dot-agent-deck connect my-vm`, which starts a daemon on the new release if none is running, or `ssh <host> '~/.local/bin/dot-agent-deck daemon status'` to see whether one is. On a host where a systemd user service runs the daemon, systemd starts the new one, so this means the unit does not restart the service: check that it keeps `Restart=on-failure` ([Keep the daemon running](remote-requirements.md#keep-the-daemon-running)) and run `systemctl --user restart dot-agent-deck.service` on the host.
- **`Upgrade of 'my-vm' failed while checking the restarted daemon: … and it is still the daemon that was asked to restart`**. The old daemon agreed to restart but never stopped, and nothing replaced it: run `dot-agent-deck remote upgrade my-vm` again, or `dot-agent-deck daemon restart` on the host.
- **`… another restart of it is already in progress.`** Someone else, from another terminal or the desktop app, is restarting the same daemon. Wait for that to finish.
- **`… the remote command did not finish within 45s, so it was stopped`** (75s while restarting). The host answered ssh, but the deck on it did not reply in time. If it happened while checking the daemon, nothing was stopped. If it happened while restarting, the daemon may have restarted anyway: run `dot-agent-deck connect my-vm` to see what is running, and `dot-agent-deck remote doctor my-vm` to check the host.
- **`Installed 0.40.0 on 'my-vm'. The daemon was not restarted, because 0.40.0 is too old to restart it from here; …`** You moved to an **older** release with `--version`, or the host's Homebrew tap had an older release than the one you asked for, from before the deck could restart a daemon during an upgrade. The release is installed, nothing was stopped, the daemon keeps running, and the command exits 0. To switch to it, run `dot-agent-deck connect my-vm`: the TUI on the host restarts the daemon onto it, asking first when agents are running.

## The upgrade offer on connect

When your laptop's version is newer than the version the host reports, and stdin is a terminal, `dot-agent-deck connect` asks once before starting the session:

```
Remote 'my-vm' runs 0.43.0; you have 0.44.0 (2 running agents). Upgrade and connect? [y/N]
```

- `y` or `yes` runs the same upgrade as `remote upgrade my-vm` to your laptop's version, including its question when agents or roles are running, prints the result, then connects.
- Anything else, including `Enter`, connects to the host's current version.
- The agent count appears when it is known.
- If you chose **Keep current daemon**, the session attaches to the old daemon with your agents and does not ask a second time. If the new release also changed the attach protocol, the session cannot attach to the old daemon: it ends with `error: daemon speaks attach protocol vN, but this binary speaks vM`, leaving the daemon and its agents running. To reach them, reinstall the old release with `dot-agent-deck remote upgrade my-vm --version <old-version>`, keeping the current daemon if it asks, and connect again. If that release predates restart support, the command reports a failure while restarting the daemon; the release is still installed and your agents are untouched.
- If the install fails, `connect` prints `warning: Upgrade of 'my-vm' failed while installing the new build: …` and `Connecting to the existing 0.43.0 install instead.`, and connects anyway. Whatever the result, `connect` still connects.
- No offer is made when the host is the same or newer, or when stdin is not a terminal. A version difference never blocks `connect`: the host runs its own TUI and daemon, so your laptop's version does not affect the session.

Without the offer, for example after `remote upgrade` kept the current daemon, the TUI on the host finds a daemon from a different build when you next `connect`. With nothing running it restarts the daemon onto the new version without asking; with agents running it shows a prompt naming them, where `S` restarts the daemon (the listed agents stop) and any other key keeps it.

## Hosts where Homebrew installed the deck

`remote add` and `remote upgrade` first look for an installed Homebrew formula on the host, either `dot-agent-deck` or `dot-agent-deck-beta`. They find Homebrew on the host's `PATH` or under `/opt/homebrew`, `/usr/local` or `/home/linuxbrew/.linuxbrew`. When a formula owns the install:

- Nothing is downloaded to `~/.local/bin`. The registry records the install method as `homebrew` and the binary as `<prefix>/bin/dot-agent-deck`, and `connect`, `remote doctor` and `hooks install` run that binary.
- `remote add` registers the version the Homebrew install reports. If it differs from `--version`, it says so.
- `remote upgrade` upgrades the installed formula (`dot-agent-deck` or `dot-agent-deck-beta`) on the host. Homebrew installs its tap's latest release and cannot install a chosen one, so `--version` is not honoured; the command records the version that landed and says so if it differs.
- With `--no-install`, the Homebrew install must report exactly `--version`.

If the host has both a Homebrew install and `~/.local/bin/dot-agent-deck`, the command uses the Homebrew one, leaves the other file alone, and prints the `ssh … 'rm ~/.local/bin/dot-agent-deck'` command to remove it. Remove it, because an older `dot-agent-deck` client runs that path on `connect`.

For an entry without a recorded binary path, `connect` first tries `~/.local/bin/dot-agent-deck`. If that copy is gone but Homebrew installed the deck, it finds and records the Homebrew binary, then connects without upgrading it. The desktop app does the same when it checks a disconnected daemon and when you press **Start daemon**. An older `dot-agent-deck` client always runs `~/.local/bin/dot-agent-deck`, so it cannot `connect` to a host whose only install is Homebrew's.
