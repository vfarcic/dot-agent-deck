# Remote Environment Requirements

What a host must provide before DOT Deck (`dot-agent-deck`) can register it with `dot-agent-deck remote add <name> <user@host>`, and what to set up so the deck keeps running there. The **host** is the machine that runs the daemon and the agents; **your laptop** is the machine you connect from. For registering and connecting see [Remote Environments](remote-environments.md); for bootstrap commands see [Remote Recipes](remote-recipes.md).

## Checklist

Everything under [Required](#required) must hold before `remote add` succeeds and an agent can run. [Recommended for persistent and safe use](#recommended-for-persistent-and-safe-use) is what keeps the daemon running across disconnects and reboots and limits what agents can reach.

| Requirement | How to check it from your laptop |
|---|---|
| Linux or macOS, amd64 or arm64 | `ssh <target> uname -s -m` prints `Linux x86_64`, `Linux aarch64`, `Linux arm64`, `Darwin x86_64` or `Darwin arm64`. |
| Non-interactive ssh with a key | `ssh -o BatchMode=yes <target> true` exits 0 and prints nothing. |
| `curl` and outbound HTTPS to GitHub (unless Homebrew installed the deck) | `ssh <target> 'curl -fsSI https://github.com'` exits 0. |
| A writable `~/.local/bin` | `ssh <target> 'mkdir -p ~/.local/bin && test -w ~/.local/bin'` exits 0. |
| The agent CLI on the login `PATH`, with its credentials | `ssh <target> '$SHELL -ilc "command -v claude"'` prints a path (substitute your agent's command). |

## Required

### Operating system and architecture

| Host | Supported | Build `remote add` installs |
|---|---|---|
| Linux on x86_64 | Yes | `linux-amd64` |
| Linux on aarch64 / arm64 | Yes | `linux-arm64` |
| macOS on Apple Silicon | Yes; see [macOS as a remote host](#macos-as-a-remote-host) | `darwin-arm64` |
| macOS on Intel | Yes; see [macOS as a remote host](#macos-as-a-remote-host) | `darwin-amd64` |
| Windows | No. `remote add` refuses it (`Remote arch is …`), and there is no Windows daemon build. Windows works as the laptop. | none |

#### Which Linux distribution

To identify the host, `remote add` reads only `uname -s -m`; it does not check the distribution. Two things do vary:

- **glibc.** The Linux release binaries are glibc builds; there is no musl build. On a musl distribution such as Alpine, install the deck on the host from source or with [Nix](installation.md#nix), put the binary (or a symlink to it) at `~/.local/bin/dot-agent-deck`, and register with `--no-install --version <the version it reports>`. Build it with `DAD_VERSION=<x.y.z>` set, or from a checkout with tags: a build that cannot tell which release it is reports a version ending in `+unknown`, and `remote add` refuses it.
- **systemd.** Only needed to [run the daemon as a service](daemon-service.md). Without systemd, and without `XDG_RUNTIME_DIR` set, the daemon's sockets go in the temp directory ([Where the deck puts its files](#where-the-deck-puts-its-files)).

### ssh access

- An OpenSSH server reachable from your laptop (port 22 unless you pass `--port`). The daemon opens no network port of its own.
- **Key-based login that needs no prompt.** `remote add`, `remote upgrade`, `remote doctor` and the checks `connect` makes before a session all run ssh with `BatchMode=yes`. A key with a passphrase must be loaded into `ssh-agent` on your laptop.
- **A host key ssh can verify without asking.** With ssh's usual setting, which asks about a key it has not seen, run `ssh <target> true` once and accept the key before `remote add`. The CLI follows your ssh config, so a policy that accepts new keys on its own also works for it. The desktop app always makes ssh check the host key strictly, against the trust sources your ssh config sets up: its known-hosts files (a host certificate authority listed there included) or a `KnownHostsCommand`. It has no first-use acceptance: it never accepts a new key on its own (`StrictHostKeyChecking accept-new`), whatever your ssh config says, and **Test connection** lists the sources it checks against ([Daemons → Watch a daemon on another machine](desktop/daemons.md#watch-a-daemon-on-another-machine)).
- **A login shell that prints nothing** on a non-interactive ssh command. `remote add` parses the output of commands it runs over ssh; a shell startup file that echoes text can make it fail with `Could not tell how dot-agent-deck is installed on the remote`.

### Software on the host

- A POSIX shell and the standard tools `uname`, `mkdir`, `chmod` and `mv`.
- **`curl`**, used by `remote add` and `remote upgrade` to download the release binary. Not needed when Homebrew installed the deck, or with `--no-install`.
- **`git`**, for the project you clone there. The deck itself does not need it to start.
- **The agent CLI** for each agent you will run, the runtime it needs, and its credentials, all available to the account the daemon runs as. The deck starts agents but does not install them. Claude Code, OpenCode, Pi, Codex, Devin and Antigravity have status reporting in the deck; other interactive terminal programs can run in a pane without it.

  | Agent | Install (one option) |
  |---|---|
  | Claude Code | `npm install -g @anthropic-ai/claude-code` (needs Node.js) |
  | OpenCode | `npm install -g opencode-ai` for OpenCode 1.x, or `npm install -g @opencode/cli` for OpenCode 2 (needs Node.js) |
  | Pi | `npm install -g @earendil-works/pi-coding-agent` (needs Node.js) |
  | Codex | `npm install -g @openai/codex` (needs Node.js) |
  | Devin | the vendor's install instructions; `devin` must end up on `PATH` |
  | Antigravity | `curl -fsSL https://antigravity.google/cli/install.sh \| bash`, then run `agy` once on the host, over `ssh`, to complete its first-run screens and sign in ([Antigravity CLI](agent-hooks.md#antigravity-cli)) |

  The daemon reads `PATH` from your login shell when it starts (it runs `$SHELL` as an interactive login shell), so a directory added to `PATH` in `~/.bashrc` or `~/.zshrc` is found. If an agent still fails to start with a bare command, see [A bare command fails to spawn](troubleshooting-agents.md#a-bare-command-like-claude-opencode-pi-codex-devin-or-agy-fails-to-spawn).

- Optional: **`bash`, `timeout`, `head` and `od`**, used by `remote doctor`'s `ForwardBound` check for a reverse tunnel. Without them that check reports `UNKNOWN`. `remote doctor`'s `AllowTcpForwarding` and `ClientAliveInterval` checks run `sshd -T`, which usually needs root; without it they report `UNKNOWN`.
- Optional: a container runtime, only if your agents run containers.

### Network

- **Inbound:** ssh only.
- **Outbound HTTPS** to:
  - GitHub release downloads (`github.com` and the storage host it redirects to), for `remote add` and `remote upgrade` to fetch the binary. Not needed with a Homebrew install or `--no-install`.
  - Your agents' model provider (for example the Anthropic API).
  - Package registries and git hosts your project uses.

On a restricted network, allow those destinations specifically. If the host cannot be given access to something your laptop can reach (an internal git server behind your VPN, say), see [Reaching networks only your laptop can see](remote-recipes.md#reaching-networks-only-your-laptop-can-see).

### Hardware

A starting point; actual use depends on project size and how many agents run at once.

| Resource | Minimum | Recommended |
|---|---|---|
| CPU | 2 vCPU | 4 vCPU |
| RAM | 2 GB | 8 GB |
| Disk | 10 GB | 40 GB |

Disk is mostly the project's working tree and build caches. RAM grows with the number of parallel agents and what they run (compilers, language servers, containers).

### Where the deck puts its files

| What | Where on the host |
|---|---|
| The binary | `~/.local/bin/dot-agent-deck`, or `<homebrew prefix>/bin/dot-agent-deck` on a Homebrew host (see [Hosts where Homebrew installed the deck](remote-upgrade.md#hosts-where-homebrew-installed-the-deck)) |
| Configuration | `~/.config/dot-agent-deck/` |
| Claude Code hooks | `~/.claude/settings.json` |
| Hook socket | `$DOT_AGENT_DECK_SOCKET` if set; else `$XDG_RUNTIME_DIR/dot-agent-deck.sock` if `XDG_RUNTIME_DIR` is set; else `dot-agent-deck-<uid>/hook.sock` in the temp directory (`$TMPDIR`, or `/tmp` when it is unset or empty) |
| Attach socket | `$DOT_AGENT_DECK_ATTACH_SOCKET` if set; else `$XDG_RUNTIME_DIR/dot-agent-deck-attach.sock`; else `dot-agent-deck-<uid>/attach.sock` in the temp directory |

To see which attach socket a running daemon is using, run `dot-agent-deck daemon endpoint` on the host; it prints the path only when a live daemon answers there. Processes that should talk to the same daemon (the TUI, hooks, the desktop app's tunnel) must see the same values of these variables; a process started with a different `XDG_RUNTIME_DIR`, or on a host without it a different `TMPDIR`, looks for a different socket. The temp-directory fallback is a directory the deck creates owner-only (mode `0700`). If another user already owns that name, the deck uses a sibling named `dot-agent-deck-<uid>.<16 hex digits>` instead and logs a warning naming both.

## Recommended for persistent and safe use

### Keep the daemon running

**Across disconnects.** The daemon that `connect` starts runs in its own session, detached from your ssh session, so it keeps running after you disconnect, as long as it has agents. That holds on a host with systemd-logind's default settings. If the host's `/etc/systemd/logind.conf` sets `KillUserProcesses=yes`, logind kills everything started from your ssh session when it ends, the daemon included; run the daemon as a systemd user service instead (**Across reboots**, in this section).

**With no agents.** A daemon exits about 30 seconds after its last client disconnects when it has no agents and no enabled schedules. That is fine for `connect`, which starts one when needed, and for the desktop app, whose **Start daemon** starts one there after asking ([Daemons → Start a daemon from the app](desktop/daemons.md#start-a-daemon-from-the-app)). Enabled schedules keep the daemon running with nobody connected, so they fire on their own; to have them fire again after a reboot or a crash, run the daemon as a service (**Across reboots**, in this section). To keep a daemon running even with no agents and no enabled schedules, turn the idle shutdown off with `DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0`; the service set up with `daemon install` runs it that way.

**Across reboots.** Agents do not survive a host reboot, and the daemon does not start again until a client starts it: the next `connect`, or **Start daemon** in the desktop app. To have the host start it at boot and after a crash, run it as a service, on the host:

```bash
~/.local/bin/dot-agent-deck daemon install
sudo loginctl enable-linger "$USER"
```

The first line writes and starts a systemd user service, `dot-agent-deck.service`; the second lets it start at boot without a login. [Run the Daemon as a Service](daemon-service.md) has what the service changes, how to give it agent credentials, and how to remove it. For `connect` to find this daemon, your ssh session must see the same `XDG_RUNTIME_DIR` as the service, which is normally the case on a systemd host, where `pam_systemd` sets it for ssh logins; check with `ssh <target> 'echo $XDG_RUNTIME_DIR'`. After `remote upgrade`, or the desktop app's **Upgrade**, there is nothing to do: the restart ends the service's daemon and systemd starts it again on the new release. The journal records the old daemon's exit as `status=75/TEMPFAIL` followed by `Scheduled restart job`; that is the upgrade's restart, not an error.

On macOS, see [macOS as a remote host](#macos-as-a-remote-host).

### Non-root user account

Run the daemon as a dedicated non-root user. The deck runs as root, but agents run as children of the daemon under the same account, so under root every command an agent runs has full control of the host. [Remote Recipes](remote-recipes.md#bootstrapping-a-linux-host) shows how to create the user.

### `~/.local/bin` on PATH

`connect` and `remote add` call the binary by its full path, so they work without it. Add it anyway so you can run `dot-agent-deck` in a shell on the host:

```bash
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc
```

### SSH hardening

- Key-based authentication only: `PasswordAuthentication no` in `sshd_config`.
- No root login: `PermitRootLogin no`.
- Follow your distribution's ssh hardening guide beyond these two.

### Credentials and one host per project

- Give agents their credentials through the daemon user's environment (for example `ANTHROPIC_API_KEY`), or the agent's own login flow. Do not put them in world-readable files or in the project.
- Agents on one host share that account's files and credentials; the deck adds no isolation between them. Use a separate host, or a separate account, for projects whose credentials should not mix.
- Keep one directory per project, for example under `~/projects/`, and move changes with git. The deck does not sync files between your laptop and the host.

### Daemon socket security

The sockets are created owner-only (mode `0600`), and a client checks that the process listening on the socket runs as the same user before using it. Other unprivileged users on the host cannot use your sockets; root and any process running as you can, which is how hooks reach the daemon. On a host shared with other users, put the sockets in a directory you own by setting both variables for every process that runs the deck. Create the directory once, on the host:

```bash
mkdir -p ~/.local/state/dot-agent-deck && chmod 700 ~/.local/state/dot-agent-deck
```

Then set the variables:

```bash
export DOT_AGENT_DECK_SOCKET="$HOME/.local/state/dot-agent-deck/daemon.sock"
export DOT_AGENT_DECK_ATTACH_SOCKET="$HOME/.local/state/dot-agent-deck/attach.sock"
```

- **In a startup file that a plain ssh command reads.** `connect`, and the desktop app when it connects to the host, run the deck there as a command over ssh, not in a login shell, and such a command reads fewer of your startup files: with zsh, the default shell on macOS, only `~/.zshenv`, not `~/.zprofile` or `~/.zshrc`. Check from your laptop: `ssh <target> 'echo $DOT_AGENT_DECK_ATTACH_SOCKET'` prints the path. If it prints nothing, `connect` looks for the daemon at the default socket instead, and starts another daemon there when none answers.
- **In the service**, if you run one. If the service's daemon is running, stop it first, once no agents need it, with `dot-agent-deck daemon stop` run in a shell that does not have the new values yet: `daemon stop` looks for the daemon at the sockets your shell names. A running daemon keeps the sockets it started on, and `connect`, looking at the new ones, would start a second daemon there. Then run `daemon install` again from a shell that has the new values. It copies them into the systemd unit or the LaunchAgent ([What the service changes](daemon-service.md#what-the-service-changes)) and, with no daemon running, starts the service on them.

A restrictive `umask 077` in the unit or login profile is a sound default on a shared host: it does not change the sockets' mode, but it does apply to other files the daemon and agents write.

## macOS as a remote host

A Mac on Apple Silicon works as a host: `remote add`, `connect`, a Claude Code agent working in a pane, disconnecting and reconnecting have been run end to end. On an Intel Mac, `remote add`, `connect`, the service and agents' status reports and `work-done` have been run; a Claude Code agent has not. Four things differ from Linux.

**Enable Remote Login.** In System Settings → General → Sharing, turn on **Remote Login** so the Mac accepts ssh.

**Log Claude Code in once, inside the pane.** Claude Code on macOS stores its credentials in the login Keychain, which an ssh session cannot unlock. The first agent prints `Not logged in · Please run /login`. Run `/login` in that pane once; Claude Code then writes `~/.claude/.credentials.json`, which later sessions use. Codex and OpenCode keep their credentials in files and need no such step. Setting `ANTHROPIC_API_KEY` for the daemon's user also works, but bills as API usage rather than against a subscription.

**Stop the Mac from sleeping.** System sleep suspends the agents; display sleep does not. On the Mac:

```bash
sudo pmset -a sleep 0          # no system sleep
sudo pmset -a displaysleep 15  # screen off after 15 minutes
sudo pmset -a disksleep 0
```

**Sockets are in the temp directory.** macOS does not set `XDG_RUNTIME_DIR`, so the sockets use the temp-directory fallback in [Where the deck puts its files](#where-the-deck-puts-its-files) unless you set `DOT_AGENT_DECK_SOCKET` and `DOT_AGENT_DECK_ATTACH_SOCKET`, in `~/.zshenv` ([Daemon socket security](#daemon-socket-security)).

**Restarting after a reboot** needs a LaunchAgent. `~/.local/bin/dot-agent-deck daemon install`, run on the Mac, writes and loads one, and launchd starts the daemon again after a crash; coming back after a reboot has not been tested on a Mac yet. Two constraints apply to any LaunchAgent:

- **It starts at GUI login, not at boot.** An unattended Mac needs automatic login to come back after a reboot, and FileVault asks for a password at startup before any automatic login. Decide that trade-off deliberately.
- **It does not read your shell profile** except for the `PATH` the daemon captures itself. Anything else the agents need, such as an `ANTHROPIC_API_KEY`, goes in the LaunchAgent's `EnvironmentVariables`.

[Run the Daemon as a Service](daemon-service.md#macos) has the details.

## What is not required

- No inbound port besides ssh.
- No particular cloud provider, hypervisor or provisioning tool. A machine that meets the requirements on this page can be anywhere, including on your desk.
- No file sync tool. Use git.
- No reverse tunnel, unless the host needs to reach a network only your laptop can reach.
