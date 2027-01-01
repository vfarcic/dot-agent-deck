# Remote Environments

A **remote environment** is a host that runs the daemon of DOT Deck (`dot-agent-deck`) and your agents, which you reach over ssh; the agents keep running there when you disconnect. In the desktop app, press **Add a deck** and an agent installs the deck on the host and adds it; from a terminal, register the host with `dot-agent-deck remote add <name> <user@host>` and open it with `dot-agent-deck connect <name>`.

**Your laptop** is the machine you connect *from*; the **host** (or **remote**) is the machine the agents run on, which can itself be a laptop.

- **Desktop app:** opens an ssh tunnel to the host's daemon and shows its agents beside your local ones. Its **Add a deck** button has an agent install the deck on the host and add it ([Let an agent add the host](#let-an-agent-add-the-host)); a host you add by hand needs DOT Deck installed first ([Using a remote from the desktop app](#using-a-remote-from-the-desktop-app)).
- **TUI:** `dot-agent-deck connect <name>` opens an ssh session and runs the TUI **on the host**, attached to the host's daemon.

Agents on the host run as the user you connect as, with everything that user has there: [What an agent on your computer or a server can reach](substrate-credentials.md#what-an-agent-on-your-computer-or-a-server-can-reach).

Check the host against [Remote Environment Requirements](remote-requirements.md) first; [Remote Recipes](remote-recipes.md) has bootstrap commands and the reverse-tunnel setup. On the host, `~/.local/bin/dot-agent-deck docs <topic>` prints these pages for the version installed there.

## Let an agent add the host

Instead of a form, DOT Deck can start an agent on your laptop, where your ssh keys, ssh config and Tailscale are, briefed to install and register the deck on the host with you: it asks for the address, the login user and a name, sets up ssh and runs `dot-agent-deck remote add --service` ([below](#register-a-remote)), hands you a command for your own terminal whenever something needs a password, passphrase, `sudo` answer or login link, and finishes with `dot-agent-deck remote test` ([Test a remote](#test-a-remote)).

- **Desktop app:** press **Add a deck** at the bottom of the Dashboard, choose **Another machine (SSH)**, choose the agent and press **Start the agent**. [Daemons → Add a deck on another machine](desktop/daemons.md#add-a-deck-on-another-machine) has which agent starts and each step.
- **TUI:** press `A` (**Add a deck**), choose **Another machine (SSH)** with `Up`, choose the agent with `Left` / `Right`, and press `Enter`. The agent starts in a new card named `add a deck`. A TUI attached to a deck elsewhere shows the command to run on your laptop instead.
- **Terminal:** `dot-agent-deck remote setup` starts it on the daemon running on your laptop, in your home directory, and prints where its pane is: a TUI attached to that daemon shows it as the `add a deck` card. `--command <cmd>` names the command; without it, it starts your `default_command` when set ([Configuration](configuration.md)), else the one supported agent installed on your laptop; with several it lists them and asks for `--command`, and with none it points to installing one or to `remote add`. With no daemon running, or one from a release before **add a deck**, it starts nothing and says why. If the agent stops as soon as it starts, for example a `default_command` that only works inside a project, it says so and names the command instead of printing where its pane is; run it again with `--command` to choose another agent.

The TUI's New Agent form does not offer it; once the deck is added, `dot-agent-deck connect <name>` attaches the TUI to it. `dot-agent-deck remote setup --cluster` starts the agent that adds a deck in a Kubernetes cluster instead ([Add a deck in a cluster](remote-kubernetes.md#add-a-deck-in-a-cluster)). Never type an API key, token, password or recovery code into the agent's pane or into its command, where the agent can read it: sign the agent in from your own terminal. A deck added this way shows its version in `remote list`, and `remote upgrade` keeps it current.

## Register a remote

To add a host by hand, run this on your laptop:

```bash
dot-agent-deck remote add my-vm deck@198.51.100.10
```

`remote add` stops at the first failing step and prints why ([Failure modes](#failure-modes)). It:

1. Checks the name, target and version, refusing a name already registered.
2. Maps `uname -s -m` on the host to a build: `linux-amd64`, `linux-arm64`, `darwin-amd64` or `darwin-arm64`; anything else is refused.
3. Uses a Homebrew install if one owns the deck there ([Hosts where Homebrew installed the deck](remote-upgrade.md#hosts-where-homebrew-installed-the-deck)); otherwise downloads the release with `curl` into `~/.local/bin/dot-agent-deck`, replacing any file there.
4. Checks that `<binary> --version` reports the expected version.
5. Runs `<binary> hooks install` on the host for Claude Code ([Hooks on the remote](#hooks-on-the-remote)).
6. With `--service`, runs `<binary> daemon install` on the host, so its daemon runs as a service and comes back after a crash or reboot ([Run the Daemon as a Service](daemon-service.md)), and prints what it reports, such as whether a Linux host needs lingering turned on. If that fails, nothing is registered.
7. Adds the entry to your laptop's [registry file](#the-registry-file). An open desktop app lists it within a few seconds.

Every ssh call runs with `BatchMode=yes`, so your key must work without a passphrase prompt (loaded into `ssh-agent`, or unencrypted), and the host key must already be trusted: run `ssh deck@198.51.100.10 true` once first. On success the last line is:

```
Added remote 'my-vm' (ssh: deck@198.51.100.10, version 0.44.0, deck at ~/.local/bin/dot-agent-deck). Run `dot-agent-deck connect my-vm` to attach.
```

`deck at` names the binary the deck runs on the host. `dot-agent-deck remote list` then shows the entry, without contacting the host.

### `remote add` reference

```
dot-agent-deck remote add [OPTIONS] <NAME> <TARGET>
```

| Argument or flag | Default | Meaning |
|---|---|---|
| `<NAME>` | required | The name you type after `connect`: 1 to 64 letters, digits, `.`, `-` and `_`, starting with a letter or digit. |
| `<TARGET>` | required | The ssh target, `[user@]host`. |
| `--port <PORT>` | `22` | ssh port. |
| `--key <KEY>` | none | ssh identity file (ssh's `-i`). Without it, your `~/.ssh/config` and ssh's default keys apply. |
| `--version <VERSION>` | this binary's version | Release to install, `X.Y.Z` or `vX.Y.Z`. Usually leave it unset. |
| `--no-install` | off | Download nothing; the host's `~/.local/bin/dot-agent-deck` (or Homebrew install) must report exactly `--version`. |
| `--service` | off | Also run the host's daemon as a service (`daemon install` there) before registering; if that fails, nothing is registered ([Run the Daemon as a Service](daemon-service.md)). |
| `--type <KIND>` | `ssh` | Transport; `ssh` is the only one. |

Example: `dot-agent-deck remote add my-vm deck@198.51.100.10 --key ~/.ssh/dot-agent-deck --port 2222`.

Other `remote` subcommands:

| Command | What it does |
|---|---|
| `dot-agent-deck remote list` | Prints the registry. Offline. |
| `dot-agent-deck remote upgrade <NAME> [--version <V>] [--no-install] [--json]` | Installs a new release on the host and restarts its daemon onto it ([Upgrading a Remote](remote-upgrade.md)). |
| `dot-agent-deck remote upgrade --all [--json]` | Upgrades every remote whose daemon runs an older release ([Upgrade every remote at once](remote-upgrade.md#upgrade-every-remote-at-once)). |
| `dot-agent-deck remote test <NAME>` | The desktop app's **Test connection** from a terminal; saves where the daemon listens ([Test a remote](#test-a-remote)). |
| `dot-agent-deck remote doctor <NAME>` | Read-only checks of ssh, the install, protocol compatibility and reverse tunnels ([Check a remote's health](#check-a-remotes-health)). |
| `dot-agent-deck remote remove <NAME>` | Removes the registry entry; the host is left as it is. |
| `dot-agent-deck connect [NAME]` | Opens the TUI on the host ([Connect](#connect)). |

## Using a remote from the desktop app

The desktop app shows a remote daemon's agents beside the local ones, through an ssh tunnel. **Add a deck** on the Dashboard installs and registers the deck for you ([Let an agent add the host](#let-an-agent-add-the-host)). To add a host by hand, DOT Deck must already be installed there:

1. **Register the host from a terminal**, the simplest route: `dot-agent-deck remote add my-vm deck@198.51.100.10 --service` installs DOT Deck there, runs its daemon as a service and adds it to the list the app shares, so the app shows it within a few seconds. Skip step 2.
2. **Or add a host whose deck is already installed** in **Settings → Daemons → Add a daemon**: fill in **Host** (and **User**, **Port**, **Key file** or **Jump host** as needed), check the suggested **Daemon name**, and press **Add this daemon**. Make sure its daemon runs, for example as a service with `~/.local/bin/dot-agent-deck daemon install` on the host ([Run the Daemon as a Service](daemon-service.md)).
3. **Press Test connection** in **Settings → Daemons** with the daemon chosen. It finds the daemon's socket and saves it once the daemon answers; until then the Dashboard shows **Daemon not configured**.
4. Pick the daemon, or **All daemons**, in the Dashboard's **Daemon** selector. If its daemon stops later, its section offers **Start daemon** ([Start a daemon from the app](desktop/daemons.md#start-a-daemon-from-the-app)). A daemon that is not a service exits about 30 seconds after its last client disconnects when it has no agents and no enabled schedules.

[Daemons](desktop/daemons.md) explains every field and **Test connection** result. The app runs ssh non-interactively and never accepts a new host key on its own, even with `StrictHostKeyChecking accept-new`: the key must verify against your known-hosts files (a host certificate authority included) or a `KnownHostsCommand`, so connect once with a plain `ssh` first.

### One list of remotes for both clients

The CLI and the desktop app share one registry file: a remote added with `remote add` appears in the app, and a daemon added in the app appears in `remote list` and opens with `connect <name>`. Removing a daemon in the app equals `remote remove`.

- The app suggests the host, lowercased, as the name (`<user>-<host>` or `<host>-2` when taken); rename it later in **Settings → Daemons**.
- `remote list` shows `unmanaged` as the version of a daemon added in the app; `dot-agent-deck remote upgrade <name>` manages it from then on.
- `connect` does not use the app's **Jump host**; add a `ProxyJump` line to `~/.ssh/config` instead.
- Changing a daemon's **Host**, **User** or **Port** in the app makes `connect` look for the binary again.

Keep the CLI and the desktop app on the same release on each machine ([Keep the CLI and the desktop app on the same release](upgrading.md#keep-the-cli-and-the-desktop-app-on-the-same-release)): an older CLI that changes the file drops the fields it does not know, such as jump hosts.

## Connect

```bash
dot-agent-deck connect my-vm
```

With no name, `connect` uses the only registered remote, or lists them and reads a number; [decks in a Kubernetes cluster](remote-kubernetes.md) are offered too. It first checks the host over ssh (`Connecting to 'my-vm'… checking the remote deck`, then `… waiting for the handshake`): the binary must answer `--version` and the attach handshake. Then it runs `ssh -t` with the host's binary, so the TUI you see is the host's, attached to the host's daemon (starting one if none runs). It stays in the foreground and exits with the remote TUI's exit code.

`connect` reads your `~/.ssh/config` (`Host` blocks, `ProxyJump`, forwards) but sets `ConnectTimeout`, `ServerAliveInterval=15` and `ServerAliveCountMax=3` itself. The checks use `BatchMode`, so a passphrase prompt or an untrusted host key fails the connect.

### The first connect

A new remote shows an empty dashboard; press `Ctrl+N` to start an agent ([Keyboard Shortcuts](keyboard-shortcuts.md)). On a macOS host, the first Claude Code agent prints `Not logged in · Please run /login`: run `/login` in that pane once ([macOS as a remote host](remote-requirements.md#macos-as-a-remote-host)).

## Detach, stop, and come back

Agents run under the daemon on the host, not under your ssh session. These leave them running:

- **Detach**: `Ctrl+C` on the dashboard, then **Detach** (the default).
- Closing the terminal, killing `ssh`, your laptop sleeping, or the network dropping.

These stop agents:

- **Stop** in the same `Ctrl+C` dialog, which shuts down every agent and the daemon after asking.
- Closing one agent: `Ctrl+D` for command mode, then `Ctrl+W`, then **Close**.
- An upgrade, when you choose **Restart now** ([Upgrading a Remote](remote-upgrade.md#upgrade-one-remote)).
- A host reboot, shutdown or system sleep. After a reboot the agents are listed in [Interrupted Work](interrupted-work.md), where you restore them with their conversation or start them over ([Restore an Agent](interrupted-work-restore.md)); [Keep the daemon running](remote-requirements.md#keep-the-daemon-running) covers the daemon.

To come back, run `dot-agent-deck connect my-vm` again, from any laptop. The TUI restores your workspace ([Resuming Sessions](session-management.md#resuming-sessions)), replaying the last 1 MiB of each agent's output. To check without the TUI: `ssh deck@198.51.100.10 '~/.local/bin/dot-agent-deck daemon status'` lists the agents and never starts a daemon.

## Surviving sleep/wake

A `connect` session recovers from your laptop sleeping or the network dropping. ssh notices a dead connection about 45 seconds after you wake (three missed 15-second probes); `connect` then prints `connection to 'my-vm' lost — reconnecting… (attempt 2/5)`, checks the host, and starts a new session attached to the same agents. After 5 sessions it prints `… could not be re-established after 5 attempts — giving up.` and exits with status 255. A first connect to a host not reachable yet retries the same way (`'my-vm' not reachable yet — retrying…`).

Only a transport failure (ssh exit status 255) is retried; a Detach, a TUI crash, a missing or broken binary, a failed handshake or a forward that could not bind ends `connect`. A host that sleeps suspends its agents; on a Mac host, prevent it with `pmset` ([macOS as a remote host](remote-requirements.md#macos-as-a-remote-host)).

## Upgrade a remote

```bash
dot-agent-deck remote upgrade my-vm
```

It installs a release (by default your laptop's) on the host and restarts the host's daemon onto it, asking first when agents run there. In the desktop app, press **Upgrade** on the remote daemon or **Upgrade all** on the Dashboard ([Upgrade a remote daemon](desktop/daemons.md#upgrade-a-remote-daemon)); `remote upgrade --all`, or `U` in the TUI, upgrades every older remote. Details: [Upgrading a Remote](remote-upgrade.md).

## Test a remote

```bash
dot-agent-deck remote test my-vm
```

`remote test` runs the desktop app's **Test connection** checks from your laptop: it finds where the host's daemon listens when no socket is saved, opens the same ssh tunnel, and checks the daemon answers and is compatible. When a daemon answered at a socket it found, it saves that socket (so the desktop app can connect) and prints `Recorded the daemon's socket <path> for my-vm.`; it never replaces a saved socket.

The first line is `remote test my-vm: <result>`, followed by what it means, a command to run when there is one, and details:

| Result | What it means | What to do |
|---|---|---|
| `Reachable` | The daemon answered and works with your laptop's deck. The remote is on the desktop app's Dashboard and in **Settings → Daemons**. | Nothing. |
| `DeckNotAnswering` | ssh works, but no daemon is listening on the host. | Run the daemon there as a service ([Run the Daemon as a Service](daemon-service.md)), or start agents under it with `dot-agent-deck connect my-vm` and detach. Then test again. |
| `DeckNotAnswering`, saying the daemon `did not answer within 15 seconds` | A daemon is running on the host and is stuck. | On the host, run `dot-agent-deck daemon stop --force`. It does not stop a stuck daemon, but prints the command that does, such as `kill 1234`: run that too. Its agents end with it. Start the daemon again, then test again. |
| `NoRemoteSocket` | The host did not say where its daemon listens. | Check the deck is installed there (`remote doctor my-vm`), start its daemon, and test again. |
| `HostKeyUnverified` | Your laptop has not accepted the host's key. | Run the command it prints once in a terminal and accept the key. |
| `AuthFailed` | ssh reached the host and the login was refused. | Check the user and the key. |
| `HostUnreachable` | ssh could not reach the host. | Check the address, the network (VPN, Tailscale) and that sshd runs there. |
| `TransportFailed` | The ssh tunnel could not be set up for another reason. | Read the details line; `remote doctor my-vm` checks ssh in more depth. |
| `SshUnavailable` | No `ssh` program was found on your laptop. | Install an OpenSSH client. |
| `ProtocolRefused` | The daemon answered, but it is a release that cannot work with your laptop's deck. | `dot-agent-deck remote upgrade my-vm`, or upgrade your laptop's deck. |
| `ContractDiffers` | The daemon answered, but it is a different version, and the desktop app will not connect to it. | `dot-agent-deck remote upgrade my-vm`, or upgrade your laptop's deck. |
| `HandshakeRefused` | The daemon answered and turned the connection away. | Read the daemon's reply on the details line. |

`remote test` never prompts for a password or passphrase and never accepts a new host key. It runs with your shell's environment, so a difference only the app sees (an ssh agent set up only for desktop apps, say) does not show here.

Exit status: `0` when the result is `Reachable`; `1` for any other result, or when a socket it found could not be saved (the remote was changed or removed while it ran); `2` when the remote is not registered, the registry cannot be read, or the entry cannot be tested (for example a `kubernetes` entry or a key path that is not absolute).

## Check a remote's health

```bash
dot-agent-deck remote doctor my-vm
```

`remote doctor` runs ten read-only checks over ssh and prints `PASS`, `WARN`, `FAIL` or `UNKNOWN` for each, with the fix under any that is not `PASS`. Whether the remote works at all is in the first three:

| Check | `PASS` means | If it fails |
|---|---|---|
| `HostReachable` | ssh connected and authenticated. | Make `ssh <target> true` work without a prompt. |
| `RemoteBinary` | The deck answered `--version` on the host. | `dot-agent-deck remote upgrade my-vm`. |
| `ProtocolCompatible` | The host's binary answered the attach handshake. | `dot-agent-deck remote upgrade my-vm`; `connect` refuses the host until this passes. |

The other seven check a **reverse tunnel**. Without one, `RemoteForward` reports `FAIL`, `ExitOnForwardFailure` `WARN` and `ForwardBound` `UNKNOWN`, so the command exits `1` even though `connect` works; [Troubleshooting with `remote doctor`](remote-recipes.md#troubleshooting-with-remote-doctor) explains every check. Exit status: `0` when all are `PASS` or `WARN`, `1` on any `FAIL` or when it could not run, `2` when the worst is `UNKNOWN`.

## Failure modes

`remote add`, `remote upgrade` and `connect` print one of these and exit non-zero ([Troubleshooting](troubleshooting.md#a-remote-will-not-connect-or-an-ssh-tunnel-to-it-is-not-working) has the same list by symptom).

### Host unreachable

`connect` prints `Could not reach remote 'my-vm': <ssh's own error>` (after retrying); `remote add` and `remote upgrade` print `Could not reach <host>:<port>.`, `ssh authentication to <target> failed.` or `ssh failed: host key not yet trusted for <target>.` without retrying.

- Run `ssh <user>@<host> true` (with `-p` and `-i` if you registered them). If that fails, the problem is ssh or the network.
- A new host key: run that `ssh` once and accept it. A changed host key: find out why before `ssh-keygen -R <host>`.
- A key with a passphrase: `ssh-add <key>`.
- A slow host: raise the probe budget, for example `DOT_AGENT_DECK_SSH_PROBE_TIMEOUT_SECS=30 dot-agent-deck connect my-vm` (seconds, default `10`).

### SSH forwarding failed

```
SSH forwarding failed for remote 'my-vm': remote port forwarding failed for listen port 1080
```

ssh could not set up a `RemoteForward` from your `~/.ssh/config` with `ExitOnForwardFailure yes` ([Reaching networks only your laptop can see](remote-recipes.md#reaching-networks-only-your-laptop-can-see)). Run `remote doctor`: its `AllowTcpForwarding` and `ForwardBound` checks tell a disabled sshd setting from a port in use.

### Remote binary missing

``Remote 'my-vm' is reachable but `dot-agent-deck` was not found at ~/.local/bin/dot-agent-deck.`` Run `dot-agent-deck remote upgrade my-vm`.

### Remote binary does not run

``Remote 'my-vm' is reachable but `~/.local/bin/dot-agent-deck --version` failed there: <error>`` means ssh works and the deck on the host is broken, for example a binary for another platform. Run `dot-agent-deck remote upgrade my-vm`.

### Handshake failed

``Remote 'my-vm' did not answer the `daemon hello` handshake…`` means the host's deck is too old or broken: run `dot-agent-deck remote upgrade my-vm`. `Remote 'my-vm' rejected the protocol handshake…` means it answered with an error: check the host's log ([Enabling Debug Logs](troubleshooting.md#enabling-debug-logs)) and free disk space.

### `remote add` and `remote upgrade` errors

| Message starts with | Cause | Fix |
|---|---|---|
| `A remote named '<name>' already exists` | The name is taken. | Pick another, or `remote remove <name>` first. |
| `Invalid remote name` | The name breaks the [naming rules](#remote-add-reference). | Use letters, digits, `.`, `-`, `_`. |
| `Invalid remote address` | The target, port or key path was refused. | Pass a plain `[user@]host`. |
| `Invalid --version` | Not `X.Y.Z` or `vX.Y.Z`. | Fix the version. |
| `This dot-agent-deck build does not know its own version` | Your build's `--version` ends in `+unknown`. | Pass `--version <x.y.z>`. |
| `No remote named '<name>'` | The name is not registered. | `dot-agent-deck remote list`. |
| `Remote arch is …` | Another OS or architecture. | Use a supported host. |
| `Failed to detect remote arch` | `uname -s -m` failed. | Check the host's shell. |
| `Failed to download dot-agent-deck v<version> …` | No outbound HTTPS to GitHub, no `curl`, no such release, or `~/.local/bin` not writable. | Fix egress, install `curl`, or check the version. |
| `Installed binary reports … but expected …` | The host has another version (common with `--no-install`). | Drop `--no-install`, or pass the host's version. |
| `The remote's dot-agent-deck build does not know its own version` | The host's binary reports `+unknown`. | Drop `--no-install`, or rebuild it with `DAD_VERSION=<x.y.z>` set. |
| `` `dot-agent-deck hooks install` on remote failed`` | Writing `~/.claude/settings.json` failed. | Read the quoted error; often a malformed `settings.json`. |
| `` `dot-agent-deck daemon install` on remote failed`` | `remote add --service` could not set up the service; nothing was registered. | Read the quoted error ([Run the Daemon as a Service](daemon-service.md)), or run `remote add` without `--service`. |
| `` `brew upgrade dot-agent-deck` on remote failed`` | Homebrew on the host failed. | Run `brew upgrade dot-agent-deck` on the host. |
| `Could not tell how dot-agent-deck is installed on the remote` | The install check printed something unexpected. | Make the login shell silent over ssh (`ssh <target> true` prints nothing). |

## Hooks on the remote

Agents report to the daemon on the same host over a local socket, so a dropped connection loses nothing. `remote add` and `remote upgrade` install Claude Code's hooks; each time the deck starts on the host, it writes hooks for each of Claude Code, OpenCode, Codex and Antigravity it finds there. Pi needs none.

If you install an agent on the host while connected, reconnect, or install its hooks on the host directly:

```bash
ssh deck@198.51.100.10 '~/.local/bin/dot-agent-deck hooks install --agent opencode'
```

`--agent` takes `claude-code` (default), `opencode`, `codex` or `antigravity`. If a card never leaves its first status, see [Hooks](troubleshooting-agents.md#hooks).

## Pull requests on the remote

An agent's [pull request badge](session-management.md#pull-request-badge) is looked up with `gh` on the host, so `gh` must be installed and signed in there (`ssh <host> gh auth status`). The desktop app opens the pull request inside the app on your laptop. `o` in the TUI opens a browser where the TUI runs, which with `connect` is the host; when none can start there, the status line shows the address to copy ([An agent has a pull request but no badge](troubleshooting.md#an-agent-has-a-pull-request-but-no-badge)).

## Getting files to the remote

Agents read files on the host, not on your laptop. Pasting text works as usual, and text copied in the TUI reaches your laptop's clipboard when your terminal accepts OSC 52 ([Copy and paste](troubleshooting.md#copy-and-paste)). Pasting an image (`Ctrl+V` in Claude Code) or dragging a file onto the terminal does not work over `connect`: the agent sees the host's clipboard, or a laptop path that does not exist there. Copy the file over and give the agent the host path:

```bash
scp ~/Desktop/screenshot.png deck@198.51.100.10:/tmp/
```

```
look at /tmp/screenshot.png and tell me what's wrong
```

Pass `scp` the same `-P <port>` and `-i <key>` you registered, unless your `~/.ssh/config` sets them.

## The registry file

Remotes are stored on your laptop in `~/.config/dot-agent-deck/remotes.toml` (`%APPDATA%\dot-agent-deck\remotes.toml` on Windows), or the file `DOT_AGENT_DECK_REMOTES` names. Change it with the commands above. A file that does not parse makes every `remote` command and `connect` fail with `Failed to parse remotes file at …`.

| Key | Meaning |
|---|---|
| `name`, `type`, `host`, `port`, `key` | The name, `ssh`, the `[user@]host` target, the port and the identity file. |
| `version` | The version the last `remote add` or `remote upgrade` installed, or `unmanaged` for an entry the desktop app added. |
| `added_at`, `upgraded_at`, `last_connected` | RFC 3339 timestamps. |
| `install`, `binary` | `local-bin` or `homebrew`, and the binary's path on the host when it is not `~/.local/bin/dot-agent-deck`. |
| `id`, `user`, `jump_host`, `socket` | Written by the desktop app: its id, a login name overriding the one in `host`, a `ProxyJump` host, and the daemon's socket path. |

## Limitations

- **ssh only.**
- **One user per host.** Agents on a host share that account's files and credentials; use separate hosts or accounts for projects that should stay apart.
- **No file sync** or file transfer to agent panes: move project changes with git, and one-off files with `scp` ([Getting files to the remote](#getting-files-to-the-remote)).

## Sections that moved to other pages

These headings moved to other pages; each keeps a pointer here so older links still land.

### Upgrade every remote at once

Moved to [Upgrading a Remote](remote-upgrade.md#upgrade-every-remote-at-once).

### When the upgrade cannot restart the daemon

Moved to [Upgrading a Remote](remote-upgrade.md#when-the-upgrade-cannot-restart-the-daemon).

### The upgrade offer on connect

Moved to [Upgrading a Remote](remote-upgrade.md#the-upgrade-offer-on-connect).

### Hosts where Homebrew installed the deck

Moved to [Upgrading a Remote](remote-upgrade.md#hosts-where-homebrew-installed-the-deck).
