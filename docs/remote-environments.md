# Remote Environments

A **remote environment** is a host that runs the daemon of DOT Deck (`dot-agent-deck`) and your agents, which you reach over ssh; the agents keep running there when you disconnect. Register the host once with `dot-agent-deck remote add <name> <user@host>`, then open it with `dot-agent-deck connect <name>` in a terminal, or add it as a daemon in the desktop app.

Two words are used throughout this page: **your laptop** is the machine you connect *from*, and the **host** (or **remote**) is the machine the agents run on. That is a split of roles, not of hardware: the host can itself be a laptop.

- **Desktop:** the desktop app opens an ssh tunnel to the daemon on the host and shows its agents beside your local ones. Its **Add a deck** button starts an agent on your laptop that installs the deck on the host, runs its daemon there as a service and adds it for you. A host you add by hand in **Settings → Daemons** needs DOT Deck installed already; the app can then start its daemon with **Start daemon** and upgrade it. See [Using a remote from the desktop app](#using-a-remote-from-the-desktop-app).
- **TUI:** `dot-agent-deck connect <name>` opens an ssh session and runs the TUI **on the host**, attached to the host's daemon. Your laptop supplies ssh and a terminal. When you disconnect, the agents on the host keep running.

**An agent can set up the host for you.** In the desktop app press **Add a deck** at the bottom of the Dashboard (or say "add a deck"); in the TUI press `Ctrl+n` and choose **add a deck** on **Mode**; from a terminal run `dot-agent-deck remote setup`. See [Let an agent add the host](#let-an-agent-add-the-host). [Register a remote](#register-a-remote) is the manual route, and the command that agent runs.

Before registering a host, check it against [Remote Environment Requirements](remote-requirements.md). [Remote Recipes](remote-recipes.md) has bootstrap commands for a fresh Linux or macOS host and the reverse-tunnel setup. On the host, `~/.local/bin/dot-agent-deck docs <topic>` prints these pages for the version installed there.

## Let an agent add the host

Real machines need more than the install, and what differs cannot be predicted: joining a Tailscale network, turning on Remote Login on a Mac, setting up an ssh key, installing an agent CLI on the host. So instead of a form, the deck can start an agent on your laptop, briefed to install and register the deck on the host with you. Start it from either client or the CLI:

- **Desktop:** press **Add a deck** at the bottom of the Dashboard, always shown however many daemons you have added, or say "add a deck" with voice control on ("add a deck using codex" names the agent).
- **TUI:** press `Ctrl+n` and choose **add a deck** on **Mode**.
- **CLI:** `dot-agent-deck remote setup`, or `dot-agent-deck remote setup --command <cmd>` to name the command that starts the agent.

In the desktop app, **Add a deck** starts your `default_command` when one is set ([Configuration](configuration.md)). Otherwise it looks for the agents installed on your laptop: one found starts straight away; several found show one button per agent, and the app remembers your pick; none found says so and points you to installing one or to `remote add` below. The choice always offers **Other…** for a command you type, such as a `devbox run …` launcher. An agent that is installed but not logged in asks you to log in. If it opens a sign-in in your browser, finish it there. Never type an API key, token, password or recovery code into the agent's pane, where the agent can read it: when an agent asks for one, quit it, sign it in from your own separate terminal, and start it again. Don't put a key or token in the **Other…** command either, since other programs running as you, the agent included, can read a command line; set it up in your own terminal so the agent finds it without the command naming it.

With voice, "add a deck using <agent>" starts that agent when it is installed on your laptop, and otherwise opens the choice saying it is not; the words only ever pick an installed agent and are never run as a command.

In the TUI, **add a deck** starts what the form's **Command** holds, or, left empty, your `default_command`, or `claude` when none is set. It runs in the directory you chose, and its card is named `add a deck`, as the desktop app names it, unless you type another **Name**. When the daemon on your laptop is from a release before **add a deck**, the TUI starts nothing and says to upgrade the daemon. `remote setup` starts the agent on the daemon already running on your laptop, in your home directory, and prints where its pane is; with no daemon running it says so and starts nothing. With `--command` it starts that command; without it, your `default_command` when one is set, else the one supported agent installed on your laptop; with several installed it lists them and asks for `--command`, and with none it says so and points to the installation docs and to `remote add` below.

The agent runs on your laptop, where your ssh keys, ssh config and Tailscale are. In its pane it:

1. asks for the host's address, the user to log in as, a name for the deck, and anything else you want done, such as "also add it to Tailscale";
2. gets ssh to the host working and installs and registers the deck with `dot-agent-deck remote add --service` ([below](#register-a-remote)), with the daemon set up as a service there ([Run the Daemon as a Service](daemon-service.md));
3. stops and tells you what to do whenever only you can do it. Anything that asks for a password, a passphrase or a `sudo` answer (installing your ssh key with `ssh-copy-id`, for example) it gives you as a command to run in your own terminal, outside the agent's pane, so the agent never sees the secret, and waits for you to say it is done. The same goes for a login link such as Tailscale's and for a macOS permission prompt. If the host cannot be reached yet, it tells you what to do on the host first;
4. checks the new deck with `dot-agent-deck remote test` ([Test a remote](#test-a-remote)), which runs the same checks as the desktop app's **Test connection** and saves where the daemon listens, and tells you it is added: on the desktop Dashboard under the name you gave it, within a few seconds and without restarting the app, and reachable from a terminal with `dot-agent-deck connect <name>`.

Close the agent's pane when it is done. A deck added this way is installed and managed by the deck, so `remote list` shows its version and `remote upgrade` keeps it current. In the desktop app, **Settings → Daemons** stays the place to change its details later.

## Register a remote

To add a host by hand, run this on your laptop:

```bash
dot-agent-deck remote add my-vm deck@198.51.100.10
```

`remote add` does these steps in order and stops at the first failure, printing why (see [Failure modes](#failure-modes)):

1. Checks the name, the ssh target and `--version`, and refuses a name that is already registered.
2. Runs `uname -s -m` on the host over ssh and maps it to a build: `Linux x86_64` → `linux-amd64`, `Linux aarch64`/`arm64` → `linux-arm64`, `Darwin x86_64` → `darwin-amd64`, `Darwin arm64` → `darwin-arm64`. Anything else is refused.
3. Checks how the deck is already installed on the host. If a Homebrew formula owns it, that install is used (see [Upgrading a Remote → Hosts where Homebrew installed the deck](remote-upgrade.md#hosts-where-homebrew-installed-the-deck)). Otherwise the host downloads the release binary from GitHub with `curl` into `~/.local/bin/dot-agent-deck`, replacing any file already there.
4. Runs `<binary> --version` on the host and checks it reports the expected version.
5. Runs `<binary> hooks install` on the host, which writes the Claude Code hooks into `~/.claude/settings.json` there. Hooks for other agents are written when the deck starts on the host; see [Hooks on the remote](#hooks-on-the-remote).
6. With `--service`, runs `<binary> daemon install` on the host, which runs the deck's daemon there as a service, so it is up whenever you connect and comes back after a crash or a reboot ([Run the Daemon as a Service](daemon-service.md)). It prints what `daemon install` reports, including whether you need to turn on lingering on a Linux host. If it fails, nothing is registered; run `remote add` again without `--service` to register the host without a service.
7. Adds the entry to your laptop's registry file (see [The registry file](#the-registry-file)). A desktop app that is open lists it within a few seconds.

Every ssh call `remote add` makes runs with `BatchMode=yes`, so ssh cannot prompt. Your key must work without a passphrase prompt (loaded into `ssh-agent`, or unencrypted), and the host's key must already be trusted, unless your `~/.ssh/config` accepts new host keys (`StrictHostKeyChecking accept-new`). Run `ssh deck@198.51.100.10 true` once first to accept the host key.

On success the last line is:

```
Added remote 'my-vm' (ssh: deck@198.51.100.10, version 0.44.0, deck at ~/.local/bin/dot-agent-deck). Run `dot-agent-deck connect my-vm` to attach.
```

`deck at` names the binary the deck runs on the host: `~/.local/bin/dot-agent-deck`, or the Homebrew one when Homebrew installed the deck there.

Check it:

```bash
dot-agent-deck remote list
```

```
NAME   TYPE  HOST                 VERSION  ADDED_AT
my-vm  ssh   deck@198.51.100.10   0.44.0   5s ago
```

`remote list` reads only the local registry; it does not contact the host. A non-default port shows as `host:port`.

### `remote add` reference

```
dot-agent-deck remote add [OPTIONS] <NAME> <TARGET>
```

| Argument or flag | Default | Meaning |
|---|---|---|
| `<NAME>` | required | The name you type after `connect`. 1 to 64 characters: letters `a`–`z` and `A`–`Z`, digits, `.`, `-` and `_`, starting with a letter or digit. Must not already be registered. |
| `<TARGET>` | required | The ssh target, `[user@]host`. Without a user, ssh's own default (your ssh config, then your local user name) applies. |
| `--port <PORT>` | `22` | ssh port. |
| `--key <KEY>` | none | ssh identity file, passed to ssh as `-i`. Without it, ssh's default key search and your `~/.ssh/config` apply. |
| `--version <VERSION>` | this binary's version | Release to install on the host, `X.Y.Z` or `vX.Y.Z` (an optional `-suffix` is accepted). Usually leave it unset so the host matches your laptop. |
| `--no-install` | off | Download nothing. The host must already have `~/.local/bin/dot-agent-deck` (or a Homebrew install) reporting exactly `--version`, or the command fails with `Installed binary reports ... but expected ...`. |
| `--service` | off | Also run the deck's daemon on the host as a service (`daemon install` there, through the binary just installed), before the host is registered. If that fails, nothing is registered. See [Run the Daemon as a Service](daemon-service.md) for what the service needs on the host. |
| `--type <KIND>` | `ssh` | Transport. `ssh` is the only one implemented; `kubernetes` is accepted by the parser and refused with `Remote type 'kubernetes' is not yet implemented`. |

Example with a non-default key and port:

```bash
dot-agent-deck remote add my-vm deck@198.51.100.10 --key ~/.ssh/dot-agent-deck --port 2222
```

Other `remote` subcommands:

| Command | What it does |
|---|---|
| `dot-agent-deck remote list` | Prints the registry as a table. Offline. |
| `dot-agent-deck remote upgrade <NAME> [--version <V>] [--no-install] [--json]` | Installs a new release on the host and restarts its daemon onto it, asking first when agents are running (see [Upgrading a Remote](remote-upgrade.md)). |
| `dot-agent-deck remote upgrade --all [--json]` | Upgrades every remote whose daemon runs an older release than this binary, one after another (see [Upgrading a Remote → Upgrade every remote at once](remote-upgrade.md#upgrade-every-remote-at-once)). |
| `dot-agent-deck remote test <NAME>` | Checks the remote from your laptop with the same steps as the desktop app's **Test connection**, and saves where its daemon listens (see [Test a remote](#test-a-remote)). |
| `dot-agent-deck remote doctor <NAME>` | Read-only diagnosis of ssh, the install and reverse tunnels (see [Check a remote's health](#check-a-remotes-health)). |
| `dot-agent-deck remote remove <NAME>` | Removes the entry from the registry. The binary, hooks, daemon and agents on the host are left as they are. |
| `dot-agent-deck connect [NAME]` | Opens the TUI on the host (see [Connect](#connect)). |

## Connect

```bash
dot-agent-deck connect my-vm
```

With no name, `connect` picks for you: with one registered remote it connects to it; with several it prints a numbered list and reads a number (three invalid answers abort).

Before it hands over your terminal, `connect` checks the host in two steps. While each runs, a terminal shows `Connecting to 'my-vm'… checking the remote deck` and then `Connecting to 'my-vm'… waiting for the handshake`; the line is erased when the session starts. Piped or redirected, nothing extra is printed. The checks are:

1. `<binary> --version` over ssh, which must print `dot-agent-deck <version>`. This finds an unreachable host, a missing binary or something else at that path.
2. `<binary> daemon hello` over ssh, which must answer the attach handshake. This finds a binary too old to connect to, or a broken install.

Then it runs `ssh -t` with the host's binary as the remote command. The TUI you see is the host's; it attaches to the host's daemon, starting one if none is running.

`connect` stays in the foreground for the whole session and exits with the remote TUI's exit code. `connect` reads your `~/.ssh/config` and does not pass `-F`, so `Host` blocks, `ProxyJump` and forwards there apply. It does set `ConnectTimeout`, `ServerAliveInterval=15` and `ServerAliveCountMax=3` on the command line, so values for those three in your config have no effect on the session.

`BatchMode` is not set on the interactive session itself, but the two checks before it use it, so a passphrase prompt fails the connect, and so does a first-time host key unless your ssh config accepts new keys (`StrictHostKeyChecking accept-new`). Accept the host key with a plain `ssh` first.

### The first connect

A new remote has no agents, so the first `connect` shows an empty dashboard. Press `Ctrl+N` to start one; see [Keyboard Shortcuts](keyboard-shortcuts.md).

On a macOS host, the first Claude Code agent prints `Not logged in · Please run /login`. Run `/login` in that pane once; see [macOS as a remote host](remote-requirements.md#macos-as-a-remote-host).

## Detach, stop, and come back

Agents run as children of the daemon on the host, not of your ssh session. Ending the session in any of these ways leaves them running:

- **Detach**: press `Ctrl+C` on the dashboard and choose **Detach** (the default). The TUI tells the daemon you left on purpose and exits, and the ssh session ends.
- Closing the terminal window, killing `ssh`, your laptop sleeping, or the network dropping. The daemon sees the connection close and keeps the agents.

These stop agents:

- **Stop** in the same `Ctrl+C` dialog: it stops every agent the daemon manages and shuts the daemon down, asking once more first while agents are running.
- Closing one agent: press `Ctrl+D` to reach command mode, then `Ctrl+W`, and choose **Close**. That stops that agent and removes its card.
- An upgrade, from `remote upgrade`, `connect`'s upgrade offer or the desktop app's **Upgrade**, when you choose **Restart now** at the question naming them (see [Upgrading a Remote](remote-upgrade.md#upgrade-one-remote)).
- Anything that stops the host: a reboot, a shutdown, or system sleep. After a reboot the agents are gone, and the deck does not bring them back on its own: they are listed in [Interrupted Work](interrupted-work.md), where you restore the agents it supports with their conversation, or start them over ([Restore an Agent](interrupted-work-restore.md)). The next `connect` does not start an agent listed there again. [Keep the daemon running](remote-requirements.md#keep-the-daemon-running) covers the daemon itself.

The `Ctrl+C` dialog looks like this:

```
  Quit dot-agent-deck?

  > Detach  — leave agents running on the daemon
    Stop    — shut down agents and daemon
    Cancel  — return to dashboard
```

To come back, run `dot-agent-deck connect my-vm` again, from the same laptop or another one. The new TUI restores your workspace (see [Resuming Sessions](session-management.md#resuming-sessions)): one pane per running agent, with its name and working directory, each replaying what the agent printed while you were away. The replay keeps the most recent 1 MiB of output per agent; anything older is dropped.

Check that the agents are still there without opening the TUI:

```bash
ssh deck@198.51.100.10 '~/.local/bin/dot-agent-deck daemon status'
```

It lists the daemon's agents, or reports that no daemon is reachable, and never starts one.

## Surviving sleep/wake

A `connect` session recovers from your laptop sleeping or the network dropping:

1. ssh probes the host every 15 seconds and ends the session after three unanswered probes, so a dead connection is noticed about 45 seconds after you wake.
2. When ssh exits with status 255 (a transport failure), `connect` prints `connection to 'my-vm' lost — reconnecting… (attempt 2/5)` to stderr, waits 2 seconds, checks the host again and starts a new session, which attaches to the same running agents.
3. It tries up to 5 sessions in total (the first plus 4 reconnects). When they are used up it prints `connection to 'my-vm' lost and could not be re-established after 5 attempts — giving up.`, resets your local terminal and exits with status 255.

The first connect retries in the same way: while the host is not reachable yet, `connect` prints `'my-vm' not reachable yet — retrying… (attempt 2/5)` and tries up to 5 times. The first connect and the reconnects have separate budgets.

Only a transport failure (ssh exit status 255, or a check that cannot reach the host) triggers a retry. Any other exit status ends `connect` immediately, including a Detach (status 0) and a TUI crash on the host; so do a missing binary, a failed handshake and a forward that could not bind. These timings and counts are fixed.

This covers **your laptop** sleeping. A host that sleeps suspends its agents; on a Mac host, prevent that with `pmset` (see [macOS as a remote host](remote-requirements.md#macos-as-a-remote-host)).

## Upgrade a remote

```bash
dot-agent-deck remote upgrade my-vm
```

`remote upgrade` installs a new release on the host (by default your laptop's) and restarts the host's daemon onto it. When agents or orchestration roles are running there, it lists them, says which come back and how, and asks `Restart now? [r] / Keep current daemon [K]:` first; keeping the current daemon leaves the new release installed for its next restart. `dot-agent-deck remote upgrade --all`, or `U` in the TUI, upgrades every remote whose daemon runs an older release, asking once per busy remote. In the desktop app, press **Upgrade** on the remote daemon, or **Upgrade all** on the Dashboard ([Daemons → Upgrade a remote daemon](desktop/daemons.md#upgrade-a-remote-daemon)). `connect` offers the upgrade itself when your laptop is newer than the host.

[Upgrading a Remote](remote-upgrade.md) has the flags, the output, the upgrade offer on `connect`, hosts where Homebrew installed the deck, and what to do when the daemon cannot be restarted.

## Test a remote

```bash
dot-agent-deck remote test my-vm
```

`remote test` is the terminal's counterpart of the desktop app's **Test connection**: it runs the same checks, from your laptop. When the remote has no daemon socket saved yet, it asks the host where the deck's daemon listens; then it opens the same ssh tunnel the app opens and checks that the daemon answers and is compatible with your laptop's deck. When a daemon answered at a socket it found, it saves that socket for the remote, which is what lets the desktop app connect to it, and prints `Recorded the daemon's socket <path> for my-vm.` It never replaces a socket that is already saved.

The first line names the result, `remote test my-vm: <result>`, followed by a sentence saying what it means, a command to run when there is one, and the details behind it:

| Result | What it means | What to do |
|---|---|---|
| `Reachable` | The daemon answered and works with your laptop's deck. The remote is on the desktop app's Dashboard and in **Settings → Daemons**. | Nothing. |
| `DeckNotAnswering` | ssh works, but no daemon is listening on the host. | Run the daemon there as a service ([Run the Daemon as a Service](daemon-service.md)), or start agents under it with `dot-agent-deck connect my-vm` and detach. Then test again. |
| `NoRemoteSocket` | The host did not say where its daemon listens. | Check the deck is installed there (`remote doctor my-vm`), start its daemon, and test again. |
| `HostKeyUnverified` | Your laptop has not accepted the host's key. | Run the command it prints once in a terminal and accept the key. |
| `AuthFailed` | ssh reached the host and the login was refused. | Check the user and the key. |
| `HostUnreachable` | ssh could not reach the host. | Check the address, the network (VPN, Tailscale) and that sshd runs there. |
| `TransportFailed` | The ssh tunnel could not be set up for another reason. | Read the details line; `remote doctor my-vm` checks ssh in more depth. |
| `SshUnavailable` | No `ssh` program was found on your laptop. | Install an OpenSSH client. |
| `ProtocolRefused` | The daemon answered, but it is a release that cannot work with your laptop's deck. | `dot-agent-deck remote upgrade my-vm`, or upgrade your laptop's deck. |
| `ContractDiffers` | The daemon answered, but it is a different version, and the desktop app will not connect to it. | `dot-agent-deck remote upgrade my-vm`, or upgrade your laptop's deck. |
| `HandshakeRefused` | The daemon answered and turned the connection away. | Read the daemon's reply on the details line. |

The compatibility check is your laptop's CLI's, which matches the desktop app's when both are the same release. `remote test` never prompts: it does not ask for a password or a passphrase, and it does not accept a host key you have not accepted before. It runs with your shell's environment, so a difference only the app sees (an ssh agent set up only for desktop apps, say) does not show here.

Exit status: `0` when the result is `Reachable`; `1` for any other result, or when a socket it found could not be saved (the remote was changed or removed while it ran); `2` when the remote is not registered, the registry cannot be read, or the entry cannot be tested (for example a `kubernetes` entry or a key path that is not absolute).

## Check a remote's health

```bash
dot-agent-deck remote doctor my-vm
```

`remote doctor` runs ten read-only checks over ssh and prints one line per check, `PASS`, `WARN`, `FAIL` or `UNKNOWN`, with the fix under any that is not `PASS`. For whether the remote works at all, read the first three:

| Check | `PASS` means | If it fails |
|---|---|---|
| `HostReachable` | ssh connected and authenticated. | Fix ssh first: `ssh <target> true` must work without a prompt. |
| `RemoteBinary` | The deck answered `--version` on the host. | `dot-agent-deck remote upgrade my-vm`. |
| `ProtocolCompatible` | The host's binary answered the attach handshake. | `dot-agent-deck remote upgrade my-vm`; `connect` refuses the host until this passes. |

The other seven checks diagnose a **reverse tunnel** in your ssh config. On a remote you use without one, expect `RemoteForward` to report `FAIL` ("ssh resolved no reverse tunnel for this destination"), `ExitOnForwardFailure` `WARN` and `ForwardBound` `UNKNOWN`, which makes the overall result `FAIL` and the exit status `1` even though `connect` works. Those three lines are only relevant if you set up a tunnel; [Troubleshooting with `remote doctor`](remote-recipes.md#troubleshooting-with-remote-doctor) explains every check.

Exit status: `0` when every check is `PASS` or `WARN`; `1` when any check is `FAIL`, or the command could not run (unknown name, unreadable registry); `2` when nothing failed but at least one check is `UNKNOWN`.

## Failure modes

`remote add`, `remote upgrade` and `connect` print one of these messages and exit non-zero. [Troubleshooting](troubleshooting.md#a-remote-will-not-connect-or-an-ssh-tunnel-to-it-is-not-working) has the same list from the symptom side.

### Host unreachable

From `connect`:

```
Could not reach remote 'my-vm': <ssh's own error>
Check your ssh config (`~/.ssh/config`), the host is up, and the network path is open.
```

From `remote add` and `remote upgrade`, the same class of problem starts with `Could not reach <host>:<port>.`, `ssh authentication to <target> failed.` or `ssh failed: host key not yet trusted for <target>.`, and quotes ssh's own error. These two commands do not retry.

`connect` retries this class (see [Surviving sleep/wake](#surviving-sleepwake)), so one or more `not reachable yet — retrying…` lines above it are normal. Host-key and authentication failures are in this class for `connect` and are retried too.

What to do:

- Run `ssh <user>@<host> true` (with `-p` and `-i` if you registered them). If that fails, the problem is ssh or the network, not the deck.
- A host key that is not yet known: run that `ssh` once and accept the key. A host key that changed: find out why before running `ssh-keygen -R <host>` and reconnecting.
- A key with a passphrase: add it to `ssh-agent` (`ssh-add <key>`).
- A slow host (a VM starting up, a VPN coming up): raise the probe budget, for example `DOT_AGENT_DECK_SSH_PROBE_TIMEOUT_SECS=30 dot-agent-deck connect my-vm`. It is in seconds, defaults to `10`, and is clamped to 1–3600.

### SSH forwarding failed

```
SSH forwarding failed for remote 'my-vm': remote port forwarding failed for listen port 1080
The remote port may already be bound, or `AllowTcpForwarding` may be disabled on the remote. Run `dot-agent-deck remote doctor my-vm` to distinguish the cause.
```

ssh reached the host and authenticated, but could not set up a `RemoteForward` your `~/.ssh/config` asks for, with `ExitOnForwardFailure yes` set. This only happens with a tunnel configured; see [Reaching networks only your laptop can see](remote-recipes.md#reaching-networks-only-your-laptop-can-see). Run `remote doctor`: its `AllowTcpForwarding` and `ForwardBound` checks tell a disabled sshd setting from a port already in use. Not retried.

### Remote binary missing

```
Remote 'my-vm' is reachable but `dot-agent-deck` was not found at ~/.local/bin/dot-agent-deck. Run `dot-agent-deck remote upgrade my-vm` to (re)install.
```

Nothing at the recorded path printed `dot-agent-deck <version>`. Run `dot-agent-deck remote upgrade my-vm`. If that fails with `Failed to download dot-agent-deck …`, see that message in [`remote add` and `remote upgrade` errors](#remote-add-and-remote-upgrade-errors). Not retried.

### Handshake failed

```
Remote 'my-vm' did not answer the `daemon hello` handshake, so its `dot-agent-deck` is too old or the install is broken. Run `dot-agent-deck remote upgrade my-vm` to reinstall.
```

Run the suggested `remote upgrade`. A different message, `Remote 'my-vm' rejected the protocol handshake…`, means the host's deck answered with an error; look at the host's log (see [Enabling Debug Logs](troubleshooting.md#enabling-debug-logs)) and its free disk space before retrying.

### `remote add` and `remote upgrade` errors

| Message starts with | Cause | Fix |
|---|---|---|
| `A remote named '<name>' already exists` | The name is taken. | Pick another name, or `remote remove <name>` first. |
| `Invalid remote name` | The name breaks the rules in [the reference](#remote-add-reference). | Use letters, digits, `.`, `-`, `_`, starting with a letter or digit. |
| `Invalid remote address` | The target, port or key path was refused (for example a host starting with `-`). | Pass a plain `[user@]host`. |
| `Invalid --version` | Not `X.Y.Z` or `vX.Y.Z`. | Fix the version. |
| `This dot-agent-deck build does not know its own version` | Your local build could not tell which release it is (its `--version` ends in `+unknown`), so it has no version to install by default. | Pass `--version <x.y.z>`. |
| `No remote named '<name>'` | `remote upgrade`, `remote remove` or `connect` got an unregistered name. | `dot-agent-deck remote list`. |
| `Remote arch is …; supported: linux-{amd64,arm64}, darwin-{amd64,arm64}.` | The host is another OS or architecture. | Use a supported host. |
| `Failed to detect remote arch` | `uname -s -m` failed on the host. | Check the host's shell. |
| `Failed to download dot-agent-deck v<version> for <platform> from <url>.` | The host has no outbound HTTPS to GitHub, no `curl`, the release does not exist, or `~/.local/bin` is not writable. | Fix egress, install `curl`, or check the version. |
| `Installed binary reports … but expected …` | The binary on the host is another version (common with `--no-install`). | Drop `--no-install`, or pass the version the host has. |
| `The remote's dot-agent-deck build does not know its own version` | The binary on the host was built without a version (its `--version` ends in `+unknown`), so it cannot be checked against `--version`. | Drop `--no-install` to install a release, or rebuild the host's binary with `DAD_VERSION=<x.y.z>` set. |
| `` `dot-agent-deck hooks install` on remote failed`` | Writing `~/.claude/settings.json` on the host failed. | Read the error it quotes; it is often a malformed existing `settings.json`. |
| `` `dot-agent-deck daemon install` on remote failed`` | `remote add --service` could not set up the service on the host, for example because it has no service manager the deck can use. Nothing was registered. | Read the error it quotes and [Run the Daemon as a Service](daemon-service.md), or run `remote add` again without `--service`. |
| `` `brew upgrade dot-agent-deck` on remote failed`` | Homebrew on the host failed. | Run `brew upgrade dot-agent-deck` on the host and read its output. |
| `Could not tell how dot-agent-deck is installed on the remote` | The install check printed something unexpected. | Check that the host's login shell starts cleanly over non-interactive ssh (`ssh <target> true` prints nothing). |

## Hooks on the remote

Agents report their status and orchestration events to the daemon on the same host, over a local socket. Nothing crosses the network, so a dropped connection cannot lose them.

- `remote add` and `remote upgrade` run `hooks install`, which covers Claude Code.
- Every time the deck starts on the host (each `connect`, or `daemon serve`), it writes hooks or plugins for each of Claude Code, OpenCode, Codex, Devin and Antigravity that it detects on the host (Claude Code and OpenCode by their configuration directory, Codex, Devin and Antigravity by their command, `agy` for Antigravity, on `PATH`). Pi needs no hook: its extension is set up when a Pi agent starts.

If you install an agent on the host while connected, reconnect, or install its hooks on the host directly:

```bash
ssh deck@198.51.100.10 '~/.local/bin/dot-agent-deck hooks install --agent opencode'
```

`--agent` takes `claude-code` (the default), `opencode`, `codex`, `devin` or `antigravity`. If a card never leaves its first status, see [Hooks](troubleshooting-agents.md#hooks).

## Pull requests on the remote

An agent's [pull request badge](session-management.md#pull-request-badge) is looked up with GitHub's `gh` command on the host, in the agent's working directory there, so `gh` has to be installed and signed in on the host (`ssh <host> gh auth status`), not only on your laptop. Opening it differs between the clients. The desktop app opens the page inside the app on your laptop. `o` in the TUI runs where the TUI runs, which with `connect` is the host, so it opens a browser on the host. On a host with no desktop session, or when no browser can be started there, the status line shows the pull request's address instead, so you can copy it and open it on your laptop, or open the pull request from the desktop app. See [Troubleshooting → An agent has a pull request but no badge](troubleshooting.md#an-agent-has-a-pull-request-but-no-badge).

## Getting files to the remote

Agents read files on the host. A file on your laptop is not visible to them, which matters most for images. Text is different: pasting text with your terminal's paste key types it into the agent's prompt as usual, and text you copy in the TUI reaches your laptop's clipboard when your terminal accepts OSC 52 ([Troubleshooting → Copy and paste](troubleshooting.md#copy-and-paste)).

| Method | Works over `connect`? |
|---|---|
| Paste an image from the clipboard (`Ctrl+V` in Claude Code) | No. The agent reads the clipboard of the host, not your laptop. |
| Drag and drop onto the terminal | No. Your terminal inserts a path on your laptop, which does not exist on the host; the agent reports a missing file. |
| A path on the host, for example "look at /tmp/screenshot.png" | Yes. |

Copy the file over, then give the agent the host path:

```bash
scp ~/Desktop/screenshot.png deck@198.51.100.10:/tmp/
```

```
look at /tmp/screenshot.png and tell me what's wrong
```

If you registered the remote with `--port` or `--key`, pass the same values to `scp` (`-P <port>`, `-i <key>`) unless a `Host` block in `~/.ssh/config` already sets them.

## Using a remote from the desktop app

The desktop app shows a remote daemon's agents alongside the local ones, reached through an ssh tunnel from your laptop. **Add a deck** on the Dashboard does the install and the registration for you ([Let an agent add the host](#let-an-agent-add-the-host)). To add a host by hand instead, it needs DOT Deck installed on the host; adding a remote by hand does not install DOT Deck, but the app can start the host's daemon:

1. Install DOT Deck on the host, most simply with `dot-agent-deck remote add my-vm deck@198.51.100.10` from a machine with the CLI.
2. In the app, open **Settings → Daemons** and press **Add a daemon**, fill in **Host** (and **User**, **Port**, **Key file** or **Jump host** as needed), check the suggested **Daemon name**, and press **Add this daemon**. Then, in **Settings → Daemons** with the new daemon chosen, press **Test connection**, which also finds the daemon's socket and saves it once the daemon answers there.
3. Pick the daemon in the **Daemon** selector on the Dashboard, or **All daemons**. When no daemon is running on the host, its section says so and offers **Start daemon**; press it and confirm ([Daemons → Start a daemon from the app](desktop/daemons.md#start-a-daemon-from-the-app)).
4. To keep the daemon up while nothing uses it, keep agents running under it, or run it as a service: pass `--service` to `remote add`, or run `~/.local/bin/dot-agent-deck daemon install` on the host ([Run the Daemon as a Service](daemon-service.md)). A daemon with no agents and no enabled schedules exits about 30 seconds after its last client disconnects.

[Daemons](desktop/daemons.md) explains the fields and every **Test connection** result. The app runs ssh non-interactively, so your key must work without a passphrase prompt, and the host's key must verify against the trust sources your ssh config sets up: its known-hosts files (a host certificate authority listed there included) or a `KnownHostsCommand`. The app has no first-use acceptance: it does not accept a new host key on its own, even when your ssh config would (`StrictHostKeyChecking accept-new`), so with the usual known-hosts setup, connect once with a plain `ssh` first.

### One list of remotes for both clients

The CLI and the desktop app read and write the same registry file. A remote added with `remote add` appears in the app, and a daemon added in the app appears in `remote list` and opens with `connect <name>`. Each client edits one entry at a time under a lock, so an edit from one does not undo the other's. Removing a daemon in the app is the same as `remote remove`: the host is not touched.

- The app shows each daemon by its name, the one `connect <name>` takes. When you add a daemon it suggests the host, lowercased, with characters a name cannot hold replaced by `-` (for example `build.example.com`); if that is taken, `<user>-<host>`, then `<host>-2`, `<host>-3` and so on. Keep it or type your own. A daemon can be renamed later in **Settings → Daemons**, and `connect` takes the new name straight away.
- `remote list` shows `unmanaged` as the version of a daemon added in the app, because the CLI did not install its binary. `dot-agent-deck remote upgrade <name>` installs and manages it from then on.
- `connect` does not use a **Jump host** set in the app. For a host reachable only through a bastion, add a `ProxyJump` line for it to `~/.ssh/config`; `connect` runs your system `ssh`, which reads it.
- Changing a daemon's **Host**, **User** or **Port** in the app forgets the recorded install method and binary path, so `connect` tries `~/.local/bin/dot-agent-deck` first and can rediscover a Homebrew install if that path is missing. Changing **Key file** or **Jump host** keeps them. The CLI has no command that edits an entry.

Keep the CLI and the desktop app on the same release on each machine; `dot-agent-deck upgrade` and the desktop app's upgrade dialog each upgrade both ([Upgrading → Keep the CLI and the desktop app on the same release](upgrading.md#keep-the-cli-and-the-desktop-app-on-the-same-release)). A CLI older than the shared list rewrites the whole file when it changes it (`remote add`, `remote remove`, `remote upgrade`, or `connect` when a session ends cleanly) and drops the fields it does not know: the app may fall back to the local daemon, jump hosts need entering again, and **Test connection** needs running again. A desktop app older than the shared list shows no remote daemons once a newer one has moved them into it.

## The registry file

Remotes are stored on your laptop in `~/.config/dot-agent-deck/remotes.toml` (on Windows, `%APPDATA%\dot-agent-deck\remotes.toml`). Set `DOT_AGENT_DECK_REMOTES` to a file path to use a different file. Change it with the commands above rather than by hand. A file that does not parse makes every `remote` command and `connect` fail with `Failed to parse remotes file at …`.

```toml
[[remotes]]
name = "my-vm"
type = "ssh"
host = "deck@198.51.100.10"
port = 22
key = "/home/me/.ssh/dot-agent-deck"
version = "0.44.0"
added_at = "2026-09-29T10:00:00.000000000+00:00"
install = "local-bin"
```

| Key | Meaning |
|---|---|
| `name` | The remote's name. |
| `type` | `ssh`. |
| `host` | The ssh target as given to `remote add`, `[user@]host`. |
| `port` | ssh port. |
| `key` | Identity file, if one was given. |
| `version` | The version installed by the last `remote add` or `remote upgrade`, or `unmanaged` for an entry the desktop app added. |
| `added_at`, `upgraded_at`, `last_connected` | RFC 3339 timestamps. `last_connected` is set when a `connect` session ends with status 0. |
| `install` | `local-bin` or `homebrew`; absent on entries made before it existed. |
| `binary` | The binary's absolute path on the host, when it is not `~/.local/bin/dot-agent-deck`. |
| `id`, `user`, `jump_host`, `socket` | Written by the desktop app: its stable id, a login name that overrides the one in `host`, a `ProxyJump` host, and the daemon's socket path on the host. |

## Limitations

- **ssh only.** There is no other transport.
- **One user per host.** A remote is treated as one user's machine: agents on it share that account's files and credentials. Use one host (or one account) per project whose credentials should stay separate.
- **No file sync.** Project files live on the host; move changes with git. Copy one-off files with `scp` ([Getting files to the remote](#getting-files-to-the-remote)).
- **No file or image transfer** between your laptop and an agent pane. Pasting text works, and so does copying text to your laptop's clipboard when your terminal accepts OSC 52; [Getting files to the remote](#getting-files-to-the-remote) covers files.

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
