# Remote Recipes

Commands for getting a host ready for DOT Deck (`dot-agent-deck`), registering it with `dot-agent-deck remote add <name> <user@host>`, and lending it your laptop's network through an ssh tunnel. [Remote Environment Requirements](remote-requirements.md) lists what a host must provide; [Remote Environments](remote-environments.md) covers connecting, detaching and upgrading.

Adapt these to your environment: nothing in `remote add` depends on the cloud, hypervisor or distribution the host runs.

## Getting a machine

- **One you already have**: a home server, a Raspberry Pi 5, a spare Mac, an old laptop left plugged in.
- **A local VM**, for example with Multipass:

  ```bash
  multipass launch 24.04 --name dad-dev --cpus 2 --memory 2G --disk 20G
  multipass shell dad-dev
  ```

- **A cloud VM**: the smallest instance that meets [the hardware requirements](remote-requirements.md#hardware), running a glibc-based Linux ([Which Linux distribution](remote-requirements.md#which-linux-distribution)), with your ssh public key installed.

## Bootstrapping a Linux host

These use Debian/Ubuntu package names; substitute your distribution's.

**1. As `root` on the host**, install what the deck and your agent need (here Claude Code; other agents are in [Software on the host](remote-requirements.md#software-on-the-host)). As a non-root user with `sudo`, prefix each command with `sudo` and skip to step 3.

```bash
apt-get update
apt-get install -y curl git nodejs npm
npm install -g @anthropic-ai/claude-code
```

**2. Create a non-root user** and turn off root and password logins; agents run as the daemon's account, so under root they control the host. Still as root:

```bash
adduser --disabled-password --gecos "" deck
mkdir -p /home/deck/.ssh
cp ~/.ssh/authorized_keys /home/deck/.ssh/
chown -R deck:deck /home/deck/.ssh
chmod 700 /home/deck/.ssh
chmod 600 /home/deck/.ssh/authorized_keys
```

Check from your laptop that `ssh deck@<address> true` works. Only then, as root:

```bash
sed -i 's/^#\?PermitRootLogin.*/PermitRootLogin no/' /etc/ssh/sshd_config
sed -i 's/^#\?PasswordAuthentication.*/PasswordAuthentication no/' /etc/ssh/sshd_config
systemctl restart ssh
```

The service is `ssh` on Debian and Ubuntu and `sshd` on most others. The `deck` user has no password, so it cannot use `sudo`: do system-wide installs before turning off root login.

**3. As the user the deck will run as**, put `~/.local/bin` on `PATH` and log your agent in (for Claude Code, run `claude` once), or give the daemon's user its API key ([Credentials and one host per project](remote-requirements.md#credentials-and-one-host-per-project)):

```bash
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc
mkdir -p ~/.local/bin
```

If your agent needs a newer Node.js than the distribution ships, install it from [NodeSource](https://github.com/nodesource/distributions) or with `nvm`.

**4. From your laptop**, accept the host key, then register and connect:

```bash
ssh deck@<address> true
dot-agent-deck remote add dad-dev deck@<address>
dot-agent-deck connect dad-dev
```

Add `--key ~/.ssh/<key>` to `remote add` if ssh does not find your key by default. `remote add` ends with `Added remote 'dad-dev' …`, and `connect` opens an empty dashboard where `Ctrl+N` starts an agent.

**5. Optional:** run `~/.local/bin/dot-agent-deck daemon install` on the host so the daemon starts with the host and after a crash ([Keep the daemon running](remote-requirements.md#keep-the-daemon-running)).

On a home network, the host's mDNS name (`hostname.local`) works as the address; from outside it, use a VPN such as Tailscale or ZeroTier, or a forwarded ssh port.

## Bootstrapping a macOS host

1. Turn on **Remote Login** (System Settings → General → Sharing).
2. Install your agent CLI. macOS includes the `curl` that `remote add` uses.
3. Stop the Mac from sleeping (`pmset`, see [macOS as a remote host](remote-requirements.md#macos-as-a-remote-host)).
4. From your laptop: `ssh <user>@<mac>.local true`, then `dot-agent-deck remote add my-mac <user>@<mac>.local` and `dot-agent-deck connect my-mac`.
5. In the first Claude Code pane, run `/login` once.

## Reaching networks only your laptop can see

When your laptop reaches an internal git server or package registry (over a corporate VPN, say) and the host does not, agents start fine and the first `git clone` fails. A `Host` block in your laptop's `~/.ssh/config` can lend the host your laptop's network through a reverse tunnel, with nothing to configure in the deck: `connect` and the desktop app's connection to that host both use it. The tunnel works while one of them is connected ([Limits](#limits)). It has been tested with a service reachable only from the laptop, not against a real corporate VPN.

**On the host**, sshd must allow TCP forwarding (`AllowTcpForwarding yes`), OpenSSH's default, which some distributions (Alpine among them) and hardening baselines turn off. Check with `sudo sshd -T | grep allowtcpforwarding`, or `dot-agent-deck remote doctor <name>`. sshd uses the **first** value it finds, so edit an existing line rather than appending one, then reload sshd.

### Reverse SOCKS proxy (recommended)

One rule covers HTTPS git, private registries and internal APIs. On your **laptop**, in `~/.ssh/config`, with the host name you registered:

```
Host deck-vm.example
    RemoteForward 1080
    ExitOnForwardFailure yes
```

`RemoteForward` with a port and **no destination** opens a SOCKS proxy on the host's loopback port 1080 that exits through your laptop (OpenSSH 7.6 or newer on the laptop). `ExitOnForwardFailure yes` makes a session whose tunnel cannot be set up fail instead of connecting without it. Then, **on the host**, point git at the proxy:

```bash
git config --global http.proxy socks5h://127.0.0.1:1080
```

Use `socks5h`, not `socks5`, so host names are resolved at your laptop. Check it: while connected, run `git ls-remote https://<internal-git-host>/<repo>.git` in a pane on the host; `dot-agent-deck remote doctor <name>` should show `ForwardBound` as `PASS`.

### Single host over ssh

For one git server that speaks ssh. On your **laptop**:

```
Host deck-vm.example
    RemoteForward 2222 git.company.com:22
    ExitOnForwardFailure yes
```

**On the host**, in `~/.ssh/config`:

```
Host company-git
    HostName 127.0.0.1
    Port 2222
    User git
    HostKeyAlias git.company.com
```

Then `git clone company-git:team/repo.git`. `HostKeyAlias` stores the server's key under its real name.

`DynamicForward` (and `ssh -D`) is the wrong direction: it opens a SOCKS listener on your laptop that exits through the host. `remote doctor`'s `DynamicForward` check reports this.

### Authentication through the tunnel

The tunnel carries traffic, not credentials:

- **A deploy key on the host (recommended)**, limited to the repositories it needs and revocable on its own.
- **A personal access token** in the host's environment works for HTTPS but leaves a long-lived token there.
- **`ForwardAgent yes` (avoid)** lets every agent on the host use your laptop's ssh-agent while you are connected. `remote doctor` warns about it.

### Limits

- **The tunnel exists only while a `connect` session or the desktop app's connection to that host is open.** Agents keep running without it, but a push through it fails and a clone or download hangs. The desktop app's **Test connection** lists the forwards your ssh config adds ([Test connection](desktop/daemons.md#test-connection)).
- **The `Host` block applies to every ssh the deck makes to that host.** If a previous session's listener is still held, the next fails with `SSH forwarding failed for remote …`. Set `ClientAliveInterval 15` and `ClientAliveCountMax 3` in the host's `sshd_config` so sshd drops a dead session in about 45 seconds, and do not open two sessions (two `connect`s, or `connect` and the desktop app) with the same forward port.
- **Forward ports are per host.** Give each laptop using one host its own port.
- **`connect` sets `ConnectTimeout`, `ServerAliveInterval` and `ServerAliveCountMax`** itself, overriding them in your `Host` block; forwarding options are untouched.

### Troubleshooting with `remote doctor`

```bash
dot-agent-deck remote doctor deck-vm
```

`remote doctor` runs ten checks and prints each as `PASS`, `WARN`, `FAIL` or `UNKNOWN`, with the fix under any that is not `PASS`, then an `Overall:` line. It changes nothing: no ssh config, `sshd_config`, registry entry or host file, and its sessions set up none of your forwards. As any ssh does, a first connection with `StrictHostKeyChecking accept-new` adds the host key to `known_hosts`. For a destination-less `RemoteForward`, `ForwardBound` sends the three-byte SOCKS5 greeting to that port on the host.

| Status | Meaning |
|---|---|
| `0` | Every check is `PASS` or `WARN`. |
| `1` | At least one `FAIL`, or the command could not run (unknown name, unreadable registry). |
| `2` | No `FAIL`, but at least one `UNKNOWN`. |

On a host **without** a reverse tunnel, `RemoteForward` is `FAIL`, `ExitOnForwardFailure` `WARN` and `ForwardBound` `UNKNOWN`, so it exits `1`; only the first three checks matter there.

| Check | What it reads | `FAIL` / `WARN` / `UNKNOWN` and what to do |
|---|---|---|
| `HostReachable` | an ssh session to the host | `FAIL`: make `ssh <target> true` work without a prompt. `UNKNOWN`: `ssh` could not start on your laptop. |
| `RemoteBinary` | `<binary> --version` on the host | `FAIL`: `dot-agent-deck remote upgrade <name>`. `UNKNOWN`: fix the earlier failure first. |
| `ProtocolCompatible` | `<binary> daemon hello` on the host | `FAIL`: `dot-agent-deck remote upgrade <name>`; `connect` refuses the host until this passes. |
| `RemoteForward` | `ssh -G` on your laptop | `FAIL`: no `RemoteForward` for this host. Add `RemoteForward 1080`, or ignore it if you use no tunnel. |
| `DynamicForward` | `ssh -G` | `FAIL` (or `WARN` beside a `RemoteForward`): replace the `DynamicForward` with `RemoteForward <port>`. |
| `ExitOnForwardFailure` | `ssh -G` | `FAIL` with a tunnel, `WARN` without: add `ExitOnForwardFailure yes`. |
| `AllowTcpForwarding` | `sshd -T` on the host | `FAIL`: set `AllowTcpForwarding yes` (edit the existing line) and reload sshd. `UNKNOWN`: needs root; run `sudo sshd -T \| grep allowtcpforwarding` on the host. |
| `ClientAliveInterval` | `sshd -T` on the host | `WARN`: set `ClientAliveInterval 15` and `ClientAliveCountMax 3`. `UNKNOWN`: run `sudo sshd -T \| grep clientalive` on the host. |
| `ForwardBound` | a loopback connection to the forward's port on the host | See [Reading `ForwardBound`](#reading-forwardbound). |
| `ForwardAgent` | `ssh -G` | `WARN`: `ForwardAgent yes`. Prefer a deploy key ([Authentication through the tunnel](#authentication-through-the-tunnel)). |

#### `AllowTcpForwarding no` versus a port already in use

Both give the same ssh error, `remote port forwarding failed for listen port 1080`. The doctor tells them apart:

```
FAIL    AllowTcpForwarding   the remote's sshd refuses reverse (`-R`) tunnels (`AllowTcpForwarding no`)
FAIL    ForwardBound         port 1080 is not bound on the remote, which the sshd policy above explains
```

```
PASS    AllowTcpForwarding   the remote's sshd permits reverse (`-R`) tunnels (`AllowTcpForwarding yes`)
FAIL    ForwardBound         port 1080 is not bound on the remote, though its sshd permits the tunnel
```

In the second case, if you are connected, something else holds the port: use another port for this laptop or stop whatever holds it. If you are not connected, it is expected; run the doctor again while connected.

#### Reading `ForwardBound`

`ForwardBound` probes only the first `RemoteForward` that `ssh -G` resolves, and never creates the forward itself.

| Result | Meaning | What to do |
|---|---|---|
| `PASS` … answered the SOCKS5 no-auth handshake | A SOCKS proxy is listening (possibly another one on the same port). | Nothing. |
| `FAIL` … is not bound on the remote | Nothing listens there. | See [`AllowTcpForwarding no` versus a port already in use](#allowtcpforwarding-no-versus-a-port-already-in-use). |
| `FAIL` … is held by something else | Another service answered. | Use another port, or stop that service. |
| `FAIL` … accepted the connection and then never answered | Another, silent service holds the port. | Use another port, or stop that service. |
| `UNKNOWN` … a tunnel to a concrete destination carries no greeting | Your `RemoteForward` names a destination, so the doctor sends nothing to it. | Check with `ss -ltnp` on the host, or use the destination-less form. |
| `UNKNOWN` … the live bind state on the remote was not observed | No tunnel is configured, or the host lacks `bash`, `timeout`, `head` or `od`. | Install them, or ignore it without a tunnel. |
| `UNKNOWN` … not a shape this probe will target | The listen address is not an IPv4 literal, a non-link-local IPv6 literal, or a plain host name. | Rewrite the listen address in `~/.ssh/config`. |

## Common first-time failures

`remote add` stops at the first failing step and prints why ([Failure modes](remote-environments.md#failure-modes) lists them all). On a fresh host, most often:

- **`ssh failed: host key not yet trusted for …`**: run `ssh <target> true` once and accept the key.
- **`ssh authentication to … failed`**: wrong user, or a key with a passphrase. Check the image's default user, pass `--key`, or `ssh-add` the key.
- **`Failed to download dot-agent-deck …`**: no `curl`, or no outbound HTTPS to GitHub.
- **An agent command not found in a pane**: the agent is not on the host's login `PATH`. Check with `ssh <target> '$SHELL -ilc "command -v claude"'`.
