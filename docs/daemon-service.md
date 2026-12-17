# Run the Daemon as a Service

`dot-agent-deck daemon install` sets up the daemon of DOT Deck (`dot-agent-deck`) as a user service, so it runs without a client attached: a systemd user unit on Linux, a LaunchAgent on macOS. The service manager then starts the daemon when you log in, or at boot on Linux with lingering on, and again after a crash or an upgrade.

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

**Check:** `dot-agent-deck daemon status` lists the daemon's agents; `systemctl --user status dot-agent-deck.service` shows `active (running)`; on macOS, `launchctl print gui/$(id -u)/ai.devopstoolkit.dot-agent-deck` shows the job.

Running `daemon install` again is safe: it rewrites the unit or plist and leaves a running service running, and the new settings apply from its next start. To apply them now, run `dot-agent-deck daemon stop` once no agents need the daemon, then `daemon install` again. When changing the socket overrides (`DOT_AGENT_DECK_SOCKET`, `DOT_AGENT_DECK_ATTACH_SOCKET`), run `daemon stop` before you change them in your shell, since it looks for the daemon at the sockets your shell names.

**A daemon is already running.** If a daemon started some other way (by the TUI or `connect`) holds the sockets, `daemon install` sets the service up without starting it, and says so; the service starts at your next login. To switch now, run `dot-agent-deck daemon stop` (it refuses while agents that would not come back with their conversation run, such as orchestration roles; close them or pass `--force`), then `systemctl --user start dot-agent-deck.service`, or on macOS the `launchctl` command the output prints.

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
- **After an upgrade, the deck can take a moment to answer (Linux).** Before systemd starts the new daemon it ends whatever the agents left running, for up to 10 seconds. If you open the TUI or press **Start daemon** in the desktop app meanwhile, the deck waits for the service instead of starting a separate daemon beside it. If the service does not come up, the deck starts its own daemon after about two minutes.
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

## macOS

The service is a LaunchAgent, `~/Library/LaunchAgents/ai.devopstoolkit.dot-agent-deck.plist`, logging to `~/Library/Logs/dot-agent-deck.log`. Coming back after a reboot has not been tested on a Mac yet; if the service misbehaves, check `launchctl print` and that log, and please report it.

- **It starts at login, not at boot.** An unattended Mac needs automatic login to come back after a reboot, and FileVault asks for a password at startup before any automatic login.
- **Running out of memory.** A build macOS kills stops only that build; launchd restarts the service only when the daemon itself ends.
- **Over ssh**, `daemon install` may not be able to load the plist while nobody is logged in at the Mac. It then exits with an error naming `launchctl bootstrap`; the plist loads at the next login.

## Remove the service

```bash
dot-agent-deck daemon uninstall
```

It removes the unit or plist, so the daemon no longer starts at login or boot. It does not stop a running daemon or its agents; `dot-agent-deck daemon stop` does. A drop-in you added stays in `~/.config/systemd/user/dot-agent-deck.service.d/`; delete it yourself.

## When it goes wrong

- **`daemon install` says no daemon answered in time.** Run `systemctl --user status dot-agent-deck.service` and `journalctl --user -u dot-agent-deck.service`. If the service runs, your shell and the service disagree about the sockets: compare `echo $XDG_RUNTIME_DIR` with the service's (normally `/run/user/<your uid>`), and see [Where the deck puts its files](remote-requirements.md#where-the-deck-puts-its-files).
- **`daemon install` says systemd loads `dot-agent-deck.service` from another file.** Remove an older unit of that name elsewhere in systemd's search path, or run `daemon install` from a shell without a custom `XDG_CONFIG_HOME`.
- **Every agent stopped at once and the journal says `Failed with result 'oom-kill'`.** Run `dot-agent-deck daemon install` again; it applies at once, without stopping the agents. `systemctl --user show dot-agent-deck.service -p OOMPolicy` then reads `OOMPolicy=continue`; in a unit of your own, add that line under `[Service]`.
- **`systemctl --user` fails with `Failed to connect to bus`.** No systemd user session runs for this login, as in some `su` and container shells. Log in as the user directly and run `daemon install` there.
- **The deck takes up to 90 seconds to come back after an upgrade (Linux).** The service was set up by an older release, so systemd waits longer for what the agents left running. Wait for it: the desktop app's **Upgrade** or **Start daemon** may say the daemon did not answer in time, and the deck still comes back. To shorten the wait to 10 seconds from then on, run `dot-agent-deck daemon install` again once; it does not stop the agents.
- **The service is stopped and its log says `daemon already running`.** Another daemon, usually one the TUI or the desktop app started, holds the sockets, so the service stopped and left that daemon running. To switch back to the service, once no agents need that daemon, run `dot-agent-deck daemon stop`, then `systemctl --user start dot-agent-deck.service`, or on macOS `dot-agent-deck daemon install`. If the log repeats the line every few seconds, the service runs an older release: upgrade the deck, and the repeats stop.
- **Windows.** `daemon install` supports Linux and macOS. In WSL it works when systemd is enabled (`systemd=true` under `[boot]` in `/etc/wsl.conf`).
