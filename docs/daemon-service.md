# Run the Daemon as a Service

`dot-agent-deck daemon install` sets up the daemon of DOT Deck (`dot-agent-deck`) as a user service, so it runs without a client attached: a systemd user unit on Linux, a LaunchAgent on macOS, a Task Scheduler task on Windows. The service manager then starts the daemon when you log in, or at boot on Linux with lingering on, and again after a crash or an upgrade.

Without it, the daemon starts when you open the deck and stops about 30 seconds after the last client disconnects if no agent runs and no schedule is enabled, and after a reboot it stays down until a client starts it. Use the service when the daemon must be up on its own: a [schedule](scheduled-tasks.md) that should fire after an overnight reboot, a [remote host](remote-environments.md), or a daemon the desktop app should find already running. The desktop app, the TUI and `connect` find the service's daemon with no extra setup; setting it up is a shell command, with no control in either client.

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

The second line appears once the daemon answers. The service runs the deck at the path in the first line, so if you later install the deck elsewhere (for example moving from Homebrew to the install script), run `daemon install` again.

**Check:** `dot-agent-deck daemon status` lists the daemon's agents; `systemctl --user status dot-agent-deck.service` shows `active (running)`; on macOS, `launchctl print gui/$(id -u)/ai.devopstoolkit.dot-agent-deck` shows the job; on Windows, `schtasks /Query /TN dot-agent-deck-daemon-<your user name>` shows the task as `Running`.

Running `daemon install` again is safe: it rewrites the unit, plist or task and leaves a running service running, and the new settings apply from its next start. To apply them now, run `dot-agent-deck daemon stop` once no agents need the daemon, then `daemon install` again. When changing the socket overrides (`DOT_AGENT_DECK_SOCKET`, `DOT_AGENT_DECK_ATTACH_SOCKET`), run `daemon stop` before you change them in your shell, since it looks for the daemon at the sockets your shell names.

**A daemon is already running.** If a daemon started some other way (by the TUI or `connect`) holds the sockets, `daemon install` sets the service up without starting it, and says so; the service starts at your next login. To switch now, run `dot-agent-deck daemon stop` (it refuses while agents that would not come back with their conversation run, such as orchestration roles; close them or pass `--force`), then `systemctl --user start dot-agent-deck.service`, or on macOS and Windows the command the output prints.

## Start at boot (Linux)

A systemd user service starts when you log in. To start it at boot without a login, as an unattended machine or a remote host needs, turn on lingering once:

```bash
sudo loginctl enable-linger "$USER"
```

`daemon install` prints this line when lingering is off; it does not run `sudo` itself.

## What the service changes

- **The idle shutdown is off.** The daemon keeps running with no agents and no clients.
- **A crash or a kill starts it again**, about two seconds later on Linux. The agents stop, and the new daemon brings back the ones it can, with their conversations where it can ([Interrupted Work → What comes back on its own](interrupted-work.md#what-comes-back-on-its-own)); the rest stay listed in Interrupted work. If it crashes again within five minutes of bringing agents back, the next start brings nothing back.
- **An upgrade restarts it on the new release.** After `remote upgrade`, the desktop app's **Upgrade**, or a local upgrade that restarts the daemon, the service manager starts the new daemon. That needs the build at the service's path to be the new version; when it is not (for example a desktop app newer than the CLI beside it), the app starts its own daemon and leaves the service stopped. To hand it back, once no agents need that daemon, run `dot-agent-deck daemon stop`, then `systemctl --user start dot-agent-deck.service`.
- **`daemon stop` and the TUI's Stop stop it until you start it again**: at your next login (or boot, with lingering), or with `systemctl --user start dot-agent-deck.service`. Opening the TUI or pressing **Start daemon** in the desktop app meanwhile starts a separate daemon; stop that one before starting the service.
- **Each agent gets its own cgroup (Linux)**, so the [resource collector](telemetry-resources.md#count-detached-work-exactly-linux) counts everything an agent starts. If the service was set up by an older release, run `daemon install` again, then `systemctl --user restart dot-agent-deck.service` once its agents' work is done (the restart stops them). In a unit of your own, add `Delegate=yes` under `[Service]`.
- **A build that runs out of memory stops only itself (Linux).** When the kernel kills a process an agent started, the daemon and the other agents carry on. systemd-oomd, which some distributions such as Fedora run, can end a whole agent instead. `journalctl --user -u dot-agent-deck.service` records each kill.
- **Where it runs.** The service starts in your home directory, so it reads `~/.dot-agent-deck.toml` as a daemon started there would. If the installing shell sets the daemon's socket, state or file locations (`DOT_AGENT_DECK_SOCKET`, `DOT_AGENT_DECK_ATTACH_SOCKET`, `DOT_AGENT_DECK_STATE_DIR`, `DOT_AGENT_DECK_SCHEDULES` and the others in [Paths and endpoints](configuration-environment.md#paths-and-endpoints), `DOT_AGENT_DECK_FEATURES_CONFIG`, `DOT_AGENT_DECK_BIN`, `XDG_CONFIG_HOME` or `XDG_STATE_HOME`), the service gets the same values. Use absolute paths; `daemon install` refuses a relative one.
- **Doorbell overrides.** `daemon install` also saves `DOT_AGENT_DECK_DOORBELL_CLAUDE`, `DOT_AGENT_DECK_DOORBELL_CODEX` and `DOT_AGENT_DECK_DOORBELL_ANTIGRAVITY` from the installing shell when they are non-empty; they win over `doorbell.claude`, `doorbell.codex` and `doorbell.antigravity` in `config.toml` ([Configuration](configuration.md#turn-the-doorbell-off-for-claude-code-codex-or-antigravity)). For example `DOT_AGENT_DECK_DOORBELL_CLAUDE=0 dot-agent-deck daemon install`. Reinstall with them changed, or unset, to update or remove them; they apply from the service's next start (on macOS, the next login).

## Credentials and other environment

A service does not read your shell profile; the daemon takes only `PATH` from your login shell. Give the service what the agents need, such as `ANTHROPIC_API_KEY`, and any other variable the daemon reads that the list above leaves out, such as `OTEL_EXPORTER_OTLP_ENDPOINT` ([Telemetry](telemetry.md#where-to-set-the-variables)). An agent that logs in through its own flow (Claude Code's `/login`) needs nothing here. `daemon install` does not copy credentials.

**Linux:** add them in a drop-in, which `daemon install` does not overwrite:

```bash
systemctl --user edit dot-agent-deck.service
```

```ini
[Service]
Environment=ANTHROPIC_API_KEY=sk-ant-...
```

Or point at a file only you can read (`chmod 600`) with `EnvironmentFile=/home/you/.config/dot-agent-deck/daemon.env`. Then run `systemctl --user restart dot-agent-deck.service`, which stops the daemon's agents.

**macOS:** add them under `EnvironmentVariables` in `~/Library/LaunchAgents/ai.devopstoolkit.dot-agent-deck.plist`. `daemon install` rewrites that file, so add them again after a reinstall.

**Windows:** set them as user environment variables (`setx ANTHROPIC_API_KEY sk-ant-...`, or Settings → System → About → Advanced system settings → Environment Variables). The task picks them up from its next start: your next logon, or after `dot-agent-deck daemon stop` and `schtasks /Run /TN dot-agent-deck-daemon-<your user name>`.

## macOS

The service is a LaunchAgent, `~/Library/LaunchAgents/ai.devopstoolkit.dot-agent-deck.plist`, logging to `~/Library/Logs/dot-agent-deck.log`. Coming back after a reboot has not been tested on a Mac yet; if the service misbehaves, check `launchctl print` and that log, and please report it.

- **It starts at login, not at boot.** An unattended Mac needs automatic login to come back after a reboot, and FileVault asks for a password at startup before any automatic login.
- **Running out of memory.** A build macOS kills stops only that build; launchd restarts the service only when the daemon itself ends.
- **Over ssh**, `daemon install` may not be able to load the plist while nobody is logged in at the Mac. It then exits with an error naming `launchctl bootstrap`; the plist loads at the next login.

## Windows

The service is a Task Scheduler task named `dot-agent-deck-daemon-<your user name>` (`daemon install` prints the exact name). It runs as you, without administrator rights, and starts when you log in. Install prints something like:

```
registered task dot-agent-deck-daemon-you from C:\Users\you\AppData\Local\dot-agent-deck\daemon-task.xml (runs C:\Users\you\.local\bin\dot-agent-deck.exe daemon supervise at logon)
the daemon is running as task dot-agent-deck-daemon-you
```

The XML file in that line is a copy of the task definition for you to read; Task Scheduler keeps its own. The daemon's output goes to `daemon.log` in `%LOCALAPPDATA%\dot-agent-deck`. Starting at logon has not been tested on a Windows machine yet; if the service misbehaves, check `schtasks /Query /TN dot-agent-deck-daemon-<your user name> /V /FO LIST` and that log, and please report it.

- **It starts at logon, not at boot**, and stops when you log off. An unattended machine needs automatic sign-in to come back after a reboot.
- **A crash or a kill starts it again** about two seconds later, and an upgrade restarts it on the new release, as on Linux. Battery power, idle time and running for days do not stop it.
- **`daemon stop` stops it until your next logon**, or until you run `schtasks /Run /TN dot-agent-deck-daemon-<your user name>`.
- **A console window can appear for a moment** when the task starts at logon.
- **Variables from the installing shell** (the socket, state and file locations and the doorbell overrides listed above) are saved in the task. Credentials are not; see [Credentials and other environment](#credentials-and-other-environment).

## Remove the service

```bash
dot-agent-deck daemon uninstall
```

It removes the unit, plist or task, so the daemon no longer starts at login or boot. It does not stop a running daemon or its agents; `dot-agent-deck daemon stop` does. A drop-in you added stays in `~/.config/systemd/user/dot-agent-deck.service.d/`; delete it yourself.

## When it goes wrong

- **`daemon install` says no daemon answered in time.** Run `systemctl --user status dot-agent-deck.service` and `journalctl --user -u dot-agent-deck.service`. If the service runs, your shell and the service disagree about the sockets: compare `echo $XDG_RUNTIME_DIR` with the service's (normally `/run/user/<your uid>`), and see [Where the deck puts its files](remote-requirements.md#where-the-deck-puts-its-files).
- **`daemon install` says systemd loads `dot-agent-deck.service` from another file.** Remove an older unit of that name elsewhere in systemd's search path, or run `daemon install` from a shell without a custom `XDG_CONFIG_HOME`.
- **Every agent stopped at once and the journal says `Failed with result 'oom-kill'`.** Run `dot-agent-deck daemon install` again; it applies at once, without stopping the agents. `systemctl --user show dot-agent-deck.service -p OOMPolicy` then reads `OOMPolicy=continue`; in a unit of your own, add that line under `[Service]`.
- **`systemctl --user` fails with `Failed to connect to bus`.** No systemd user session runs for this login, as in some `su` and container shells. Log in as the user directly and run `daemon install` there.
- **The service keeps failing with `daemon already running`.** Another daemon, usually one the TUI started, holds the sockets. Run `dot-agent-deck daemon stop`, then `systemctl --user restart dot-agent-deck.service`.
- **Windows: `daemon install` says no daemon answered in time.** Run `schtasks /Query /TN dot-agent-deck-daemon-<your user name> /V /FO LIST` and read `daemon.log` in `%LOCALAPPDATA%\dot-agent-deck`. If the task runs, your shell and the task disagree about the daemon's location: run `daemon install` from a shell without `DOT_AGENT_DECK_SOCKET` or `DOT_AGENT_DECK_ATTACH_SOCKET` set, or with the values the task should use.
- **Windows: `daemon install` refuses a path containing `%`.** Task Scheduler would read it as an environment variable. Install the deck, or set the locations, under a path without `%`.
- **WSL.** Inside WSL `daemon install` is the Linux one, and it works when systemd is enabled (`systemd=true` under `[boot]` in `/etc/wsl.conf`).
