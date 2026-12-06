# Run the Daemon as a Service

`dot-agent-deck daemon install` sets up the daemon of DOT Deck (`dot-agent-deck`) as a user service, so it runs without a client attached: a systemd user unit on Linux, a LaunchAgent on macOS. The service manager then starts the daemon when you log in, or at boot on Linux with lingering on, and starts it again after a crash or an upgrade.

Without it, the daemon starts when you open the deck and stops about 30 seconds after the last client disconnects, if no agent is running and no schedule is enabled ([How it runs](getting-started.md#how-it-runs)). After a reboot or a crash it stays down until a client starts it again. That is fine while you are at the machine, but not when it has to be up on its own: a [schedule](scheduled-tasks.md) that should fire at 09:00 after an overnight reboot, a [remote host](remote-environments.md) you connect to from your laptop, or a daemon the desktop app should find already running.

The TUI, the desktop app and `connect` find the service's daemon the way they find any other, with no extra setup. Setting the service up is a shell command on that machine; neither the TUI nor the desktop app has a control for it.

## Install

Run it on the machine the daemon should run on, as the user the agents should run as:

```bash
dot-agent-deck daemon install
```

On Linux it prints something like:

```
wrote /home/you/.config/systemd/user/dot-agent-deck.service (runs /home/you/.local/bin/dot-agent-deck daemon serve)
the daemon is running as dot-agent-deck.service
```

The second line appears only once the daemon answers, so when the command exits 0 the TUI, the desktop app and `connect` can reach it. The service runs the deck at the path shown in the first line. If you later install the deck somewhere else, for example by moving from Homebrew to the install script, run `daemon install` again.

**Check:** `dot-agent-deck daemon status` lists the daemon's agents, and `systemctl --user status dot-agent-deck.service` shows `active (running)`. On macOS, `launchctl print gui/$(id -u)/ai.devopstoolkit.dot-agent-deck` shows the job.

Running `daemon install` again is safe. It rewrites the unit or plist and leaves a running service running; the new settings apply from the service's next start. To apply them now, stop the service's daemon with `dot-agent-deck daemon stop` once no agents need it, and run `daemon install` again: with nothing running, it starts the service on the new settings. When the change is to the socket overrides (`DOT_AGENT_DECK_SOCKET`, `DOT_AGENT_DECK_ATTACH_SOCKET`), run that `daemon stop` before you change them in your shell, because it looks for the daemon at the sockets your shell names.

**A daemon is already running.** If a daemon you started some other way is running (the TUI starts one, so does `connect`), `daemon install` sets the service up but does not start it, because the service cannot use the same sockets while that daemon holds them. The output says so. The service starts at your next login; to switch now, stop the running daemon with `dot-agent-deck daemon stop` (it refuses while an orchestration's roles are running or while agents that would not come back with their conversation are running; close those first, or pass `--force` to stop them. Agents it can bring back do not hold the stop up, but the stop still ends them until the daemon brings them back), then run `systemctl --user start dot-agent-deck.service`, or on macOS the `launchctl` command the output prints.

## Start at boot (Linux)

A systemd user service starts when you log in. To start it at boot without a login, which is what an unattended machine or a remote host needs, turn on lingering once:

```bash
sudo loginctl enable-linger "$USER"
```

`daemon install` prints this line when lingering is off. It does not run `sudo` itself.

## What the service changes

- **The idle shutdown is off.** The service's daemon keeps running with no agents and no clients.
- **A crash or a kill starts it again**, about two seconds later on Linux. The agents the daemon was running stopped, as after any daemon restart, and the new daemon brings back on its own the ones it can, with their conversations where it can ([Interrupted Work → What comes back on its own](interrupted-work.md#what-comes-back-on-its-own)); the rest stay listed in Interrupted work. If the daemon crashes again within five minutes of bringing agents back, the next start brings nothing back and leaves them listed for you. The next `connect` recreates a saved remote workspace, apart from the agents the deck brought back.
- **A remote upgrade restarts it on the new release.** After `remote upgrade`, or the desktop app's **Upgrade** of a remote host, the service manager starts the new daemon. There is nothing to do.
- **A local upgrade restarts it on the new build too.** When the TUI or the desktop app restarts the daemon on this machine onto a new build (after you upgrade the CLI, for example), the service manager starts the new daemon, as after a remote upgrade. That needs the build installed at the service's path to be the app's version. When it is another one, such as a desktop app newer than the CLI it runs beside, the app starts its own daemon instead and the service is left stopped: once no agents need that daemon, run `dot-agent-deck daemon stop`, then `systemctl --user start dot-agent-deck.service` (or log out and in) to hand the daemon back to the service.
- **`daemon stop` and the TUI's Stop stop it until you start it again.** The service does not undo a deliberate stop. It starts again at your next login (or boot, with lingering), or with `systemctl --user start dot-agent-deck.service`. If you open the TUI, or press **Start daemon** in the desktop app, in the meantime, that starts a daemon of its own, as it does without a service; stop that one before you start the service again.
- **Each agent's CPU and memory are counted on their own (Linux).** The service's daemon starts every agent in a cgroup of its own, so the [resource collector](telemetry-resources.md#count-detached-work-exactly-linux) counts everything an agent starts, including work that detaches from it. Stopping or restarting the service stops all its agents, and the daemon brings back the ones it can when it starts again. A service installed by a release before this one does not do it: run `dot-agent-deck daemon install` again, then restart the service once its agents' work is done (`systemctl --user restart dot-agent-deck.service`, which stops them). If you write your own unit instead, add `Delegate=yes` to its `[Service]` section.
- **A build that runs out of memory stops only itself (Linux).** When the machine runs out of memory and the kernel kills a process an agent started, such as a compiler in a large build, the service keeps running: the daemon and the other agents carry on, and the agent sees that process fail as it would in a terminal. Some distributions, Fedora among them, also run systemd-oomd, which acts before memory runs out and can end a whole agent, with everything it started, instead of one process. The service's journal (`journalctl --user -u dot-agent-deck.service`) records each kill. A service installed by an earlier release can instead stop completely when that happens, taking every agent with it: see [When it goes wrong](#when-it-goes-wrong).
- **Where it runs.** The service starts in your home directory, so it reads the same `~/.dot-agent-deck.toml` as a daemon started from a shell there. If the shell that runs `daemon install` sets the socket, state or file locations the daemon uses (`DOT_AGENT_DECK_SOCKET`, `DOT_AGENT_DECK_ATTACH_SOCKET`, `DOT_AGENT_DECK_STATE_DIR`, `DOT_AGENT_DECK_SCHEDULES` and the other daemon-side variables in [Paths and endpoints](configuration-environment.md#paths-and-endpoints), `DOT_AGENT_DECK_FEATURES_CONFIG`, `DOT_AGENT_DECK_BIN`, `XDG_CONFIG_HOME` or `XDG_STATE_HOME`), the service gets the same values, so it listens where that shell's clients look and reads the same configuration and schedules. Set them as absolute paths; `daemon install` refuses a relative one.
- **Doorbell overrides.** On Linux and macOS, `daemon install` also saves `DOT_AGENT_DECK_DOORBELL_CLAUDE`, `DOT_AGENT_DECK_DOORBELL_CODEX` and `DOT_AGENT_DECK_DOORBELL_ANTIGRAVITY` from the installing shell when they are non-empty. They override `doorbell.claude`, `doorbell.codex` and `doorbell.antigravity` in `config.toml` for agents started by that service's daemon, whether you use the TUI or the desktop app ([Configuration](configuration.md#turn-the-doorbell-off-for-claude-code-codex-or-antigravity)). For example, to save an override that turns Claude Code's doorbell off:

  ```bash
  DOT_AGENT_DECK_DOORBELL_CLAUDE=0 dot-agent-deck daemon install
  ```

  Reinstall with the variables changed to update the saved values, or unset or empty to remove them from the generated service file. A running daemon keeps its environment: the new values apply from the service's next start (on macOS, the next login). Restarting the service stops its agents; the daemon brings back the ones it can when it starts again, and the rest stay listed in [Interrupted Work](interrupted-work.md), so wait for their work to finish first if they cannot come back. To use config keys instead, remove the saved environment overrides and let the service start again; future config changes then need an agent restart, not a daemon restart.

## Credentials and other environment

A service does not read your shell profile. The daemon takes `PATH` from your login shell when it starts. Environment the agents need, such as an `ANTHROPIC_API_KEY`, has to be given to the service, and so does a variable the daemon itself reads that the list in [What the service changes](#what-the-service-changes) leaves out, such as `OTEL_EXPORTER_OTLP_ENDPOINT` ([Telemetry](telemetry.md#where-to-set-the-variables)). An agent that logs in through its own flow (Claude Code's `/login`, for example) needs nothing here. `daemon install` does not copy credentials from the installing shell into the service file.

**Linux:** add them in a drop-in, which `daemon install` does not overwrite:

```bash
systemctl --user edit dot-agent-deck.service
```

```ini
[Service]
Environment=ANTHROPIC_API_KEY=sk-ant-...
```

Or keep them in a file only you can read (`chmod 600`) and point at it with `EnvironmentFile=/home/you/.config/dot-agent-deck/daemon.env`. Then run `systemctl --user restart dot-agent-deck.service`, which stops the daemon's agents.

**macOS:** add them under `EnvironmentVariables` in `~/Library/LaunchAgents/ai.devopstoolkit.dot-agent-deck.plist`. Running `daemon install` again rewrites that file, so add them again after a reinstall.

## macOS

The service is a LaunchAgent, `~/Library/LaunchAgents/ai.devopstoolkit.dot-agent-deck.plist`, and its output goes to `~/Library/Logs/dot-agent-deck.log`, which only you can read. Installing it over ssh, starting it, starting it again after a crash and `daemon stop` have been run on macOS, on Apple Silicon and on Intel; coming back after a reboot has not been tested on a Mac yet. If it does not behave as this page describes, the `launchctl print` line above and that log are where to look, and please report it.

- **It starts at login, not at boot.** A LaunchAgent runs inside your user session, which is what gives the agents your environment and credentials. An unattended Mac therefore needs automatic login to come back after a reboot, and FileVault asks for a password at startup before any automatic login. Decide that trade-off deliberately.
- **Running out of memory.** When memory runs short, macOS ends the processes it picks. launchd starts the service again only when the daemon itself ends, so a build that macOS kills stops only that build, and the daemon and the other agents carry on. This has not been tested on a Mac yet.
- **Over ssh**, `daemon install` can write the plist but may not be able to load it while nobody is logged in at the Mac. It then exits with an error naming `launchctl bootstrap`; the plist is written, and it loads at the next login.

## Remove the service

```bash
dot-agent-deck daemon uninstall
```

It removes the unit or plist, so the daemon no longer starts at login or boot. It does not stop a daemon the service is running, or its agents. The output says when one is still running. Until that daemon stops, the service manager still starts it again if it crashes; `dot-agent-deck daemon stop` stops it for good. A drop-in you added with `systemctl --user edit` stays in `~/.config/systemd/user/dot-agent-deck.service.d/`; delete it yourself.

## When it goes wrong

- **`daemon install` says no daemon answered in time.** The service started, but the daemon did not come up where this shell looks. Run `systemctl --user status dot-agent-deck.service` and `journalctl --user -u dot-agent-deck.service`. If the service is running, the shell and the service disagree about where the sockets are: compare `echo $XDG_RUNTIME_DIR` in your shell with the service's (normally `/run/user/<your uid>`), and see [Where the deck puts its files](remote-requirements.md#where-the-deck-puts-its-files).
- **`daemon install` says systemd loads `dot-agent-deck.service` from another file.** Either an older unit with that name sits elsewhere in systemd's search path (remove it), or your shell sets `XDG_CONFIG_HOME` and the systemd user manager does not, so systemd never reads the directory the unit was written to. Run `daemon install` from a shell without that `XDG_CONFIG_HOME`, or set it for the manager too.
- **Every agent stopped at once and the journal says `Failed with result 'oom-kill'`.** The service was installed by a release that let one process running out of memory stop the whole service. Run `dot-agent-deck daemon install` again: the fix applies at once, without restarting the service or stopping its agents. Or, without reinstalling, add it as a drop-in:

  ```bash
  mkdir -p ~/.config/systemd/user/dot-agent-deck.service.d
  printf '[Service]\nOOMPolicy=continue\n' > ~/.config/systemd/user/dot-agent-deck.service.d/oom-policy.conf
  systemctl --user daemon-reload
  ```

  Either way, `systemctl --user show dot-agent-deck.service -p OOMPolicy` then reads `OOMPolicy=continue`. If you write your own unit instead, add that line to its `[Service]` section.
- **`systemctl --user` fails with `Failed to connect to bus`.** No systemd user session is running for this login, as in some `su` and container shells. Log in as the user directly (ssh or a desktop session) and run `daemon install` there.
- **The service keeps failing with `daemon already running`.** Another daemon holds the sockets, usually one the TUI started while the service was stopped. Stop it with `dot-agent-deck daemon stop`, then `systemctl --user restart dot-agent-deck.service`.
- **Windows.** `daemon install` supports Linux and macOS. In WSL it works when systemd is enabled for the distribution (`systemd=true` under `[boot]` in `/etc/wsl.conf`); without systemd, `systemctl --user` fails and `daemon install` reports that error.
