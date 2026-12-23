# Remote Environment Requirements

What a host must provide before DOT Deck (`dot-agent-deck`) can register it with `dot-agent-deck remote add <name> <user@host>`, and what to set up so the deck keeps running there. The **host** runs the daemon and the agents; **your laptop** is where you connect from. Registering and connecting: [Remote Environments](remote-environments.md); bootstrap commands: [Remote Recipes](remote-recipes.md).

## Checklist

| Requirement | How to check it from your laptop |
|---|---|
| Linux or macOS, amd64 or arm64 | `ssh <target> uname -s -m` prints `Linux x86_64`, `Linux aarch64`, `Linux arm64`, `Darwin x86_64` or `Darwin arm64`. A native Windows host, a preview, has [requirements of its own](windows.md#a-native-windows-machine-as-the-remote) in place of this list. |
| Non-interactive ssh with a key | `ssh -o BatchMode=yes <target> true` exits 0 and prints nothing. |
| `curl` and outbound HTTPS to GitHub (unless Homebrew installed the deck) | `ssh <target> 'curl -fsSI https://github.com'` exits 0. |
| A writable `~/.local/bin` | `ssh <target> 'mkdir -p ~/.local/bin && test -w ~/.local/bin'` exits 0. |
| The agent CLI on the login `PATH`, with its credentials | `ssh <target> '$SHELL -ilc "command -v claude"'` prints a path (use your agent's command). |

## Required

### Operating system and architecture

| Host | Supported | Build `remote add` installs |
|---|---|---|
| Linux on x86_64 | Yes | `linux-amd64` |
| Linux on aarch64 / arm64 | Yes | `linux-arm64` |
| macOS on Apple Silicon | Yes ([macOS as a remote host](#macos-as-a-remote-host)) | `darwin-arm64` |
| macOS on Intel | Yes ([macOS as a remote host](#macos-as-a-remote-host)) | `darwin-amd64` |
| Windows | As a preview: install the deck on it yourself first ([Windows → A native Windows machine as the remote](windows.md#a-native-windows-machine-as-the-remote)). Windows can also be the laptop, through WSL or [natively](windows.md#remote-machines-from-native-windows). | none |

#### Which Linux distribution

`remote add` reads only `uname -s -m`, not the distribution. Two things vary:

- **glibc.** The Linux release binaries need glibc. On a musl distribution such as Alpine, install the deck from source or with [Nix](installation.md#nix), put it (or a symlink) at `~/.local/bin/dot-agent-deck`, and register with `--no-install --version <the version it reports>`. Build it with `DAD_VERSION=<x.y.z>` set or from a tagged checkout, since `remote add` refuses a version ending in `+unknown`.
- **systemd** is needed only to [run the daemon as a service](daemon-service.md).

### ssh access

- An OpenSSH server reachable from your laptop (port 22 unless you pass `--port`). The daemon opens no network port.
- **Key-based login with no prompt.** `remote add`, `remote upgrade`, `remote doctor` and `connect`'s checks run ssh with `BatchMode=yes`; load a passphrase-protected key into `ssh-agent`.
- **A host key ssh can verify without asking.** Run `ssh <target> true` once and accept the key before `remote add`; the CLI also follows an ssh config that accepts new keys. The desktop app never accepts a new key on its own: it checks against your known-hosts files (a host certificate authority included) or a `KnownHostsCommand` ([Watch a daemon on another machine](desktop/daemons.md#watch-a-daemon-on-another-machine)).
- **A login shell that prints nothing** over non-interactive ssh, or `remote add` fails with `Could not tell how dot-agent-deck is installed on the remote`.

### Software on the host

- A POSIX shell with `uname`, `mkdir`, `chmod` and `mv`.
- **`curl`**, for `remote add` and `remote upgrade` to download the binary (not needed with Homebrew or `--no-install`).
- **`git`**, for your project.
- **The agent CLI** for each agent, its runtime and its credentials, available to the daemon's account. The deck starts agents but does not install them; any interactive terminal program can run in a pane, with status reporting for these:

  | Agent | Install (one option) |
  |---|---|
  | Claude Code | `npm install -g @anthropic-ai/claude-code` (needs Node.js) |
  | OpenCode | `npm install -g opencode-ai` for OpenCode 1.x, or `npm install -g @opencode/cli` for OpenCode 2 |
  | Pi | `npm install -g @earendil-works/pi-coding-agent` |
  | Codex | `npm install -g @openai/codex` |
  | Devin | the vendor's install instructions; `devin` must end up on `PATH` |
  | Antigravity | `curl -fsSL https://antigravity.google/cli/install.sh \| bash`, then run `agy` once over `ssh` to sign in ([Antigravity CLI](agent-hooks.md#antigravity-cli)) |

  The daemon takes `PATH` from your interactive login shell, so directories added in `~/.bashrc` or `~/.zshrc` are found ([A bare command fails to spawn](troubleshooting-agents.md#a-bare-command-like-claude-opencode-pi-codex-devin-or-agy-fails-to-spawn)).

- Optional: `bash`, `timeout`, `head` and `od` for `remote doctor`'s `ForwardBound` check, and root for its `sshd -T` checks; without them those report `UNKNOWN`.

### Network

- **Inbound:** ssh only.
- **Outbound HTTPS** to GitHub release downloads (`github.com` and the storage host it redirects to; not needed with Homebrew or `--no-install`), your agents' model provider, and the package registries and git hosts your project uses.

If the host cannot reach something your laptop can (an internal git server behind your VPN), see [Reaching networks only your laptop can see](remote-recipes.md#reaching-networks-only-your-laptop-can-see).

### Hardware

| Resource | Minimum | Recommended |
|---|---|---|
| CPU | 2 vCPU | 4 vCPU |
| RAM | 2 GB | 8 GB |
| Disk | 10 GB | 40 GB |

### Where the deck puts its files

| What | Where on the host |
|---|---|
| The binary | `~/.local/bin/dot-agent-deck`, or `<homebrew prefix>/bin/dot-agent-deck` ([Hosts where Homebrew installed the deck](remote-upgrade.md#hosts-where-homebrew-installed-the-deck)) |
| Configuration | `~/.config/dot-agent-deck/` |
| Claude Code hooks | `~/.claude/settings.json` |
| Hook socket | `$DOT_AGENT_DECK_SOCKET`; else `$XDG_RUNTIME_DIR/dot-agent-deck.sock`; else `dot-agent-deck-<uid>/hook.sock` in the temp directory (`$TMPDIR`, or `/tmp`) |
| Attach socket | `$DOT_AGENT_DECK_ATTACH_SOCKET`; else `$XDG_RUNTIME_DIR/dot-agent-deck-attach.sock`; else `dot-agent-deck-<uid>/attach.sock` in the temp directory |

`dot-agent-deck daemon endpoint` on the host prints the attach socket a live daemon uses. Every process that should reach one daemon (the TUI, hooks, the desktop app's tunnel) must see the same values of these variables; one started with a different `XDG_RUNTIME_DIR`, or without it a different `TMPDIR`, looks for a different socket.

## Recommended for persistent and safe use

### Keep the daemon running

**Across disconnects.** The daemon `connect` starts is detached from your ssh session and keeps running while it has agents. If the host's `/etc/systemd/logind.conf` sets `KillUserProcesses=yes`, logind kills it when you log out; run it as a service instead.

**With no agents.** A daemon exits about 30 seconds after its last client disconnects when it has no agents and no enabled schedules; `connect`, or **Start daemon** in the desktop app ([Start a daemon from the app](desktop/daemons.md#start-a-daemon-from-the-app)), starts a new one. To keep it running anyway, set `DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0` in its environment; the service `daemon install` sets up runs that way.

**Across reboots.** Agents do not survive a reboot, and the daemon stays down until a client starts it. To start it at boot and after a crash, run on the host:

```bash
~/.local/bin/dot-agent-deck daemon install
sudo loginctl enable-linger "$USER"
```

The first line writes and starts the systemd user service `dot-agent-deck.service`; the second lets it start at boot without a login ([Run the Daemon as a Service](daemon-service.md) covers credentials and removal). `connect` finds it when your ssh session has the same `XDG_RUNTIME_DIR` as the service, normally true on a systemd host (check with `ssh <target> 'echo $XDG_RUNTIME_DIR'`). After an upgrade, systemd starts the new daemon; the journal's `status=75/TEMPFAIL` and `Scheduled restart job` lines are that restart, not an error. On macOS, see [macOS as a remote host](#macos-as-a-remote-host).

### Non-root user account

Run the daemon as a dedicated non-root user: agents run under the daemon's account, so under root every command an agent runs controls the host. [Remote Recipes](remote-recipes.md#bootstrapping-a-linux-host) shows how to create one.

### `~/.local/bin` on PATH

`connect` and `remote add` call the binary by its full path, but add it to `PATH` so you can run `dot-agent-deck` on the host:

```bash
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc
```

### SSH hardening

`PasswordAuthentication no` and `PermitRootLogin no` in `sshd_config`, plus your distribution's ssh hardening guide.

### Credentials and one host per project

- Give agents credentials through the daemon user's environment (such as `ANTHROPIC_API_KEY`) or the agent's own login flow, never in world-readable files or the project.
- Agents on one host share that account's files and credentials; use a separate host or account for projects whose credentials should not mix.
- Keep one directory per project, such as under `~/projects/`, and move changes with git.

### Daemon socket security

The sockets are owner-only (mode `0600`), and a client checks that the listening process runs as the same user, so other unprivileged users cannot use them. On a shared host, put them in a directory you own:

```bash
mkdir -p ~/.local/state/dot-agent-deck && chmod 700 ~/.local/state/dot-agent-deck
export DOT_AGENT_DECK_SOCKET="$HOME/.local/state/dot-agent-deck/daemon.sock"
export DOT_AGENT_DECK_ATTACH_SOCKET="$HOME/.local/state/dot-agent-deck/attach.sock"
```

- **Set the variables in a startup file a plain ssh command reads**, since `connect` and the desktop app run the deck as an ssh command: with zsh, `~/.zshenv`, not `~/.zprofile` or `~/.zshrc`. `ssh <target> 'echo $DOT_AGENT_DECK_ATTACH_SOCKET'` must print the path, or `connect` looks at the default socket and starts another daemon there.
- **For a service**, run `dot-agent-deck daemon stop` from a shell that does not have the new values yet (it looks at the sockets your shell names), then `daemon install` from one that has them; it copies them into the service ([What the service changes](daemon-service.md#what-the-service-changes)).

A `umask 077` in the unit or login profile is a sound default on a shared host.

## macOS as a remote host

A Mac works as a host, Apple Silicon or Intel (a Claude Code agent has not been run on an Intel host). Differences from Linux:

**Enable Remote Login** in System Settings → General → Sharing.

**Log Claude Code in once, inside the pane.** Claude Code on macOS keeps credentials in the login Keychain, which an ssh session cannot unlock, so the first agent prints `Not logged in · Please run /login`. Run `/login` there once. Codex and OpenCode need no such step. `ANTHROPIC_API_KEY` for the daemon's user also works, billed as API usage.

**Stop the Mac from sleeping.** System sleep suspends the agents; display sleep does not:

```bash
sudo pmset -a sleep 0          # no system sleep
sudo pmset -a displaysleep 15  # screen off after 15 minutes
sudo pmset -a disksleep 0
```

**Sockets are in the temp directory**, since macOS sets no `XDG_RUNTIME_DIR`, unless you set the socket variables in `~/.zshenv` ([Daemon socket security](#daemon-socket-security)).

**Restarting after a reboot** needs the LaunchAgent that `~/.local/bin/dot-agent-deck daemon install` writes; launchd restarts it after a crash. It starts at GUI login, not at boot, so an unattended Mac needs automatic login (which FileVault blocks at startup), and it does not read your shell profile apart from `PATH`: put variables such as `ANTHROPIC_API_KEY` in its `EnvironmentVariables` ([Run the Daemon as a Service](daemon-service.md#macos)).

## What is not required

- No inbound port besides ssh.
- No particular cloud provider, hypervisor or provisioning tool.
- No file sync tool; use git.
- No reverse tunnel, unless the host needs a network only your laptop reaches.
