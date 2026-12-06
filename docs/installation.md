# Installation

DOT Deck (`dot-agent-deck`) has two clients: the [desktop app](desktop/index.md), and the terminal UI (TUI) in the `dot-agent-deck` binary, which is also the background daemon and the CLI. Which of them to install is the first choice to make: see [Choose a client](#choose-a-client).

After installing, `dot-agent-deck docs` lists the documentation built into the binary, and `dot-agent-deck docs <topic>` prints one page. With only the desktop app installed on macOS, `dot-agent-deck` is not on your `PATH`: run the app's copy instead, `"/Applications/Agent Deck.app/Contents/MacOS/dot-agent-deck" docs`. That copy always matches the installed version, so prefer it over the website when the two might differ. If `dot-agent-deck docs` reports an unrecognized subcommand, the installed version predates it: read the documentation at [agent-deck.devopstoolkit.ai/llms.txt](https://agent-deck.devopstoolkit.ai/llms.txt) instead, keeping in mind that the website follows the latest release rather than your installed version.

## Platform Support

| Platform | Binary (TUI, daemon, CLI) | Desktop app (alpha) |
|---|---|---|
| Linux amd64 | Yes | Yes (`.deb`, for Debian, Ubuntu and other `apt`-based distributions) |
| Linux arm64 | Yes | No |
| macOS Apple silicon | Yes | Yes (`.dmg`) |
| macOS Intel | Yes | No |
| Windows via WSL | Yes, install the Linux binary inside WSL | No |
| Windows native | No ([#164](https://github.com/vfarcic/dot-agent-deck/issues/164)) | No |

## Choose a client

DOT Deck has two clients, and both show and control the same agents. Choose before installing. If you are an agent installing DOT Deck for someone, ask them whether they want the desktop app, the terminal UI, or both.

| | Desktop app (alpha) | Terminal UI |
|---|---|---|
| What it is | A native window: one dashboard over the agents of several daemons at once, this machine's and remote ones, with each agent's terminal a click away, and voice control | The `dot-agent-deck` binary in the terminal you already use: agent cards beside their live panes, keyboard first. It attaches to one daemon at a time. The same binary is the daemon and the CLI |
| Platforms | macOS on Apple silicon (`.dmg`), Linux amd64 (`.deb`) | macOS (Apple silicon and Intel), Linux (amd64 and arm64), Windows through WSL |
| Status | Alpha: its downloads are named `dot-agent-deck-desktop-alpha-*` and are not covered by the CLI's support expectations | Stable releases, with [beta](#beta-and-stable) pre-releases |
| How to install | [Desktop app](#desktop-app) | [Choose an install method](#choose-an-install-method) |

What each choice gives you:

- **The desktop app alone** needs no other DOT Deck install: it carries its own copy of the `dot-agent-deck` binary and starts the daemon on this machine from it when you press **Start daemon** on its Dashboard ([How the desktop app gets a daemon](#how-the-desktop-app-gets-a-daemon)). The rest depends on the platform:
  - On Linux, the `.deb` also installs `/usr/bin/dot-agent-deck`, the same binary as the CLI downloads, so the terminal UI and the CLI come with it.
  - On macOS, the app's copy is not on your `PATH`, so you get no terminal UI and no `dot-agent-deck` command in a terminal. Install the CLI too when you want either, for example to run `dot-agent-deck remote add`, which installs the deck on a remote host.
- **The terminal UI alone** is the `dot-agent-deck` binary from any [install method](#choose-an-install-method): the TUI, the daemon and the CLI, without the desktop app.
- **Both**: on Linux, the `.deb` gives you both. On macOS, install the CLI and the desktop app at the same release; whichever of them you upgrade from offers to upgrade the other ([Keep the CLI and the desktop app on the same release](#keep-the-cli-and-the-desktop-app-on-the-same-release)).

## Choose an install method

These methods install the `dot-agent-deck` binary: the terminal UI, the daemon and the CLI. The desktop app is installed from its own package: see [Desktop app](#desktop-app).

| Method | Use it when |
|---|---|
| [Homebrew](#homebrew-macos--linux) | macOS or Linux, and `brew` is already installed |
| [Download a binary](#download-binary) | No package manager, or you want a specific release file |
| [Nix](#nix) | Nix with flakes, NixOS or home-manager (not Intel macOS) |
| [Build from source](#build-from-source) | Contributing, or a platform with no published binary |

Every method installs the same `dot-agent-deck` binary. Then [check the install](#verify) and read [Agent hooks](#agent-hooks).

## Homebrew (macOS / Linux)

```bash
brew tap vfarcic/tap
brew install dot-agent-deck
```

Pre-releases are published as a separate formula, `vfarcic/tap/dot-agent-deck-beta`. The two formulas conflict with each other, so uninstall one before installing the other.

On Linux, either formula also installs `dot-agent-deck-collector`, the optional program that reports each run's CPU, memory and disk ([CPU, memory and disk per run](telemetry-resources.md)). It does nothing until you start it.

## Download Binary

Release assets are named `dot-agent-deck-<os>-<arch>`:

| Platform | Asset |
|---|---|
| Linux amd64 | `dot-agent-deck-linux-amd64` |
| Linux arm64 | `dot-agent-deck-linux-arm64` |
| macOS Intel | `dot-agent-deck-darwin-amd64` |
| macOS Apple silicon | `dot-agent-deck-darwin-arm64` |

Download the one for your platform from the latest release, make it executable and put it on your `PATH` as `dot-agent-deck`:

```bash
ASSET=dot-agent-deck-linux-amd64   # pick from the table above
mkdir -p ~/.local/bin
curl -fsSL -o ~/.local/bin/dot-agent-deck \
  "https://github.com/vfarcic/dot-agent-deck/releases/latest/download/$ASSET"
chmod +x ~/.local/bin/dot-agent-deck
```

- If `dot-agent-deck --version` then reports `command not found`, `~/.local/bin` is not on your `PATH`. Add `export PATH="$HOME/.local/bin:$PATH"` to your shell's rc file and open a new shell.
- On macOS, if the binary is refused because it was downloaded from the internet, run `xattr -d com.apple.quarantine ~/.local/bin/dot-agent-deck`.
- For a specific release, replace `latest/download` with `download/<tag>`, for example `download/v0.44.0`.

**Optional: check where the file came from.** The release binaries, and the `checksums.txt` manifest beside them, carry build provenance from this repository's release workflow. With the [GitHub CLI](https://cli.github.com/) installed:

```bash
gh attestation verify ~/.local/bin/dot-agent-deck \
  --repo vfarcic/dot-agent-deck \
  --signer-workflow vfarcic/dot-agent-deck/.github/workflows/release.yml
```

It should report a verified attestation. If it does not, delete the file and download it again from the release page.

## Nix

Requires Nix with flakes enabled (`nix-command` and `flakes` in `experimental-features`). The flake builds from source and supports `x86_64-linux`, `aarch64-linux` and `aarch64-darwin`. It has no `x86_64-darwin` (Intel Mac) build; use Homebrew or a downloaded binary there. `dot-agent-deck --version` reports the released version the flake pins.

Run it once without installing:

```bash
nix run github:vfarcic/dot-agent-deck
nix run github:vfarcic/dot-agent-deck -- hooks install   # arguments after -- reach the binary
```

Install it into your user profile:

```bash
nix profile install github:vfarcic/dot-agent-deck
```

To pin a release, append its tag: `github:vfarcic/dot-agent-deck/<tag>`. Tags from before the flake was added have no flake and fail to build.

**As a flake input** (NixOS or home-manager):

```nix
{
  inputs.dot-agent-deck.url = "github:vfarcic/dot-agent-deck";
  # Optional: build against your nixpkgs instead of the one this flake pins.
  # Your nixpkgs must then carry rustc 1.99.1 or newer.
  inputs.dot-agent-deck.inputs.nixpkgs.follows = "nixpkgs";

  # NixOS
  environment.systemPackages = [ inputs.dot-agent-deck.packages.${pkgs.system}.default ];

  # home-manager
  home.packages = [ inputs.dot-agent-deck.packages.${pkgs.system}.default ];
}
```

**Via the overlay**, to reach it as `pkgs.dot-agent-deck`. The overlay builds against your nixpkgs, so it needs rustc 1.99.1 or newer there; an older rustc makes cargo stop and name the version it needs.

```nix
{
  nixpkgs.overlays = [ inputs.dot-agent-deck.overlays.default ];
  environment.systemPackages = [ pkgs.dot-agent-deck ];
}
```

### The home-manager module

`homeModules.default` installs the package and can write `~/.config/dot-agent-deck/config.toml` and `~/.config/dot-agent-deck/keybindings.toml`:

```nix
{
  imports = [ inputs.dot-agent-deck.homeModules.default ];

  programs.dot-agent-deck = {
    enable = true;

    # Rendered to ~/.config/dot-agent-deck/config.toml
    settings = {
      default_command = "claude";
      bell.on_idle = true;
    };

    # Rendered to ~/.config/dot-agent-deck/keybindings.toml
    keybindings = {
      global = {
        toggle_zoom = "Ctrl+Alt+z";
        new_pane = "";            # an empty string unbinds the action
      };
      dashboard.help = "F1";
    };
  };
}
```

| Option | Type | Default | Effect |
|---|---|---|---|
| `enable` | bool | `false` | Installs the package. |
| `package` | package | `pkgs.dot-agent-deck` when the overlay is applied, otherwise this flake's package built against your nixpkgs | The package to install. Set it to `inputs.dot-agent-deck.packages.${pkgs.system}.default` to build against the flake's pinned nixpkgs. |
| `settings` | TOML attribute set | `{ }` | Content of `config.toml`. Keys: see [Configuration](configuration.md). No file is written while it is empty. |
| `keybindings` | TOML attribute set | `{ }` | Content of `keybindings.toml`. Actions and key notation: see [Keyboard Shortcuts](keyboard-shortcuts.md#customizing-keybindings). No file is written while it is empty. |

home-manager links these files from the Nix store, so change `settings` and `keybindings` rather than editing the files or running `dot-agent-deck config set`. It does not manage `session.toml`, `remotes.toml` or `schedules.toml`, which the deck and its CLI write themselves. It does not run `dot-agent-deck hooks install`; run that once yourself after the first activation (see [Agent hooks](#agent-hooks)).

`nix develop` gives a shell with the Rust toolchain only. To work on this repository, use the repository's devbox environment instead.

## Build from Source

Requires Rust 1.99.1 or newer.

```bash
git clone https://github.com/vfarcic/dot-agent-deck.git
cd dot-agent-deck
cargo build --release --locked
```

The binary is `target/release/dot-agent-deck`. Copy it onto your `PATH` rather than running it from `target/`, because agent hooks record the binary's path. A source build's `--version` reports a version derived from `git describe`.

## Verify

```bash
dot-agent-deck --version    # prints: dot-agent-deck <version>
dot-agent-deck --help       # lists the subcommands
dot-agent-deck docs         # lists the embedded documentation topics
```

If `--version` prints the version you installed, the binary works. If another copy is found first on your `PATH`, `command -v dot-agent-deck` shows which one runs.

## Agent hooks

DOT Deck learns each agent's status (Thinking, Working, Needs Input, and so on) from hooks or plugins it installs into that agent's own configuration: Claude Code, OpenCode, Codex, Devin and Antigravity get them, and Pi uses a bundled extension. Whenever the TUI or the daemon starts, it installs them for each agent it detects, and it checks them again before it starts an agent, so usually there is nothing to do. To install them by hand, for example after installing an agent for the first time or after moving the binary:

```bash
dot-agent-deck hooks install                    # Claude Code (the default)
dot-agent-deck hooks install --agent opencode   # also codex, devin, antigravity
dot-agent-deck hooks refresh                    # check and update every installed agent's hooks
```

The hooks call the installed binary by its absolute path, so moving or deleting it breaks them until you install them again. What each agent gets, which copy of the deck the hooks run, the notice both clients show when the hooks run an older copy, and the setup notes for OpenCode 2 and the Antigravity CLI are on [Agent Hooks](agent-hooks.md).

## Desktop app

The desktop app is published alongside the CLI in releases, as an **alpha**: its assets are named `dot-agent-deck-desktop-alpha-*` and are not covered by the CLI's support expectations. What it does and lacks compared with the TUI is on [Desktop app](desktop/index.md).

| Platform | Asset | Signed |
|---|---|---|
| macOS Apple silicon | `dot-agent-deck-desktop-alpha-macos-arm64.dmg` | Signed and notarized from v0.42.0, unless that release's notes say otherwise |
| Linux amd64 | `dot-agent-deck-desktop-alpha-linux-amd64.deb` | Unsigned |

Download from the [latest release](https://github.com/vfarcic/dot-agent-deck/releases/latest) and read that release's notes: when the release has a `.dmg`, they say whether it is signed. A release the project built without signing ships an unsigned `.dmg`, and its notes say so. If the macOS package fails to build or to sign, the release ships no `.dmg` at all rather than an unsigned one. A release can also ship without one or both desktop packages while its CLI binaries are published as usual, so check the assets on the release you open.

### Verify the download

Check the file's build provenance before installing it. For the unsigned `.deb` it is the only check. It needs the [GitHub CLI](https://cli.github.com/):

```bash
gh attestation verify dot-agent-deck-desktop-alpha-macos-arm64.dmg \
  --repo vfarcic/dot-agent-deck \
  --signer-workflow vfarcic/dot-agent-deck/.github/workflows/release.yml
```

Use the name of the file you downloaded. A pass reports a verified attestation from this repository's release workflow. If it does not, do not install the file and do not override any warning your OS raises about it.

The same check works on every file a release uploads: the CLI binaries, the desktop packages, and both checksum manifests, `checksums.txt` and `checksums-desktop-alpha.txt`. It does not cover GitHub's own **Source code** archives, which GitHub generates from the tag rather than the release workflow uploading them.

### macOS

1. Open the `.dmg` and drag DOT Deck (`Agent Deck.app`) to **Applications**.
2. Launch it from Applications, where it is listed under its bundle name, **Agent Deck**. For a signed release, macOS asks only to confirm opening an app downloaded from the internet.

If macOS reports the app as damaged or from an unidentified developer:

- The release notes say the `.dmg` is signed and notarized: do not override the warning; [report it](https://github.com/vfarcic/dot-agent-deck/issues).
- The release notes say the `.dmg` is unsigned: the warning is expected. Once the file has passed [the provenance check](#verify-the-download), follow the workaround in those notes.

The app carries its own copy of the binary at `/Applications/Agent Deck.app/Contents/MacOS/dot-agent-deck` and does not put it on your `PATH`. To use `dot-agent-deck` in a terminal, install the CLI too, at the same version as the app; the app's upgrade dialog then upgrades both ([Keep the CLI and the desktop app on the same release](upgrading.md#keep-the-cli-and-the-desktop-app-on-the-same-release)).

### Linux

```bash
curl -fsSL -O \
  https://github.com/vfarcic/dot-agent-deck/releases/latest/download/dot-agent-deck-desktop-alpha-linux-amd64.deb
# check it as in "Verify the download", then:
sudo apt install ./dot-agent-deck-desktop-alpha-linux-amd64.deb
```

`apt` installs the dependencies (`libwebkit2gtk-4.1-0`, `libgtk-3-0`); `sudo dpkg -i` does not. The package is named `agent-deck`. It adds DOT Deck to the application menu under the name the package still carries, **Agent Deck**, and installs `/usr/bin/dot-agent-deck-desktop` (the app) and `/usr/bin/dot-agent-deck` (the same binary as the CLI downloads). If another `dot-agent-deck` comes earlier on your `PATH`, `command -v dot-agent-deck` shows which one runs.

Launch it from the application menu or with `dot-agent-deck-desktop`. Remove it with `sudo apt remove agent-deck`.

### How the desktop app gets a daemon

With no daemon running, the desktop app's Dashboard shows **Daemon disconnected** with a **Start daemon** button: press it and confirm, and the app starts the daemon and connects ([Desktop app → Daemons → Start a daemon from the app](desktop/daemons.md#start-a-daemon-from-the-app)). You can also start a daemon yourself:

- **Run the TUI**: `dot-agent-deck` starts a daemon if none is running. Both clients can be open at once.
- **Run the daemon alone**: `dot-agent-deck daemon serve` runs it in the foreground of that terminal until `Ctrl+C`. On macOS without a CLI install: `"/Applications/Agent Deck.app/Contents/MacOS/dot-agent-deck" daemon serve`.

A daemon with no clients, no agents and no enabled [schedules](scheduled-tasks.md) exits after about 30 seconds, and a daemon that has just started counts as having no clients. So:

- A `daemon serve` that nothing connects to within 30 seconds exits. Connect promptly, or run `DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0 dot-agent-deck daemon serve` to keep it up until it is stopped.
- While the desktop app is connected, or any agent is running, the daemon stays up.
- Quitting the TUI with **Detach** leaves the daemon running under the same rule. Quitting it with **Stop** shuts the daemon down, and the desktop app then shows **Daemon disconnected**.
- Quitting the desktop app leaves agents running.

The app looks for the daemon at the same default socket as the TUI. If you set `DOT_AGENT_DECK_ATTACH_SOCKET` for the TUI, set it in the app's environment too. A **remote** daemon needs the deck installed on its host; the app can then start the daemon there. See [Desktop app → Daemons](desktop/daemons.md#what-a-remote-daemon-must-already-have).

### Keep the app and the daemon on the same release

When it connects, the app checks whether it and the daemon can work together:

| Situation | What the Dashboard shows | What to do |
|---|---|---|
| The two are compatible | Connects normally | Nothing |
| One of them is older, and the app could misread some of what the daemon reports | **Incompatible daemon**, saying which of the two is older and that the app has not connected, with **Connect anyway** | Update the older one; for a remote daemon older than the app, press **Upgrade** ([Daemons → Upgrade a remote daemon](desktop/daemons.md#upgrade-a-remote-daemon)). **Connect anyway** connects until you quit the app, but some of what the daemon shows may be wrong. |
| The two cannot work together | **Incompatible daemon**, saying which of the two is older, without Connect anyway | For a remote daemon older than the app, press **Upgrade**. Otherwise update the older one, then restart the daemon with the matching binary: `dot-agent-deck daemon restart`, then start it again with the TUI or `daemon serve` |

**Technical details** under the message shows the exact versions on each side, which is what to include in a bug report.

When the daemon on this machine is an older release that the app can still work with, the app restarts it onto the app's version without being asked when nothing is running on it, and asks first, listing what would stop, when agents are running. See [Desktop app → Daemons → Upgrade the CLI and the daemon on this machine](desktop/daemons.md#upgrade-the-cli-and-the-daemon-on-this-machine).

`daemon restart` refuses while agents that would not come back with their conversation, orchestration roles among them, are live; see [Recycling the local daemon](#recycling-the-local-daemon). Upgrade the CLI and the desktop app together to avoid all of this: `dot-agent-deck upgrade` and the TUI offer to upgrade the desktop app too, and the desktop app offers the CLI on its Dashboard's **Local daemon** section ([Keep the CLI and the desktop app on the same release](upgrading.md#keep-the-cli-and-the-desktop-app-on-the-same-release)).

## How it runs

The first `dot-agent-deck` run starts a per-user background daemon and connects to it over a Unix socket: `$XDG_RUNTIME_DIR/dot-agent-deck-attach.sock` when `XDG_RUNTIME_DIR` is set, otherwise a per-user directory under the system temp directory. `DOT_AGENT_DECK_ATTACH_SOCKET` overrides the path. The same daemon serves local runs; a [remote](remote-environments.md) host runs its own.

The daemon owns the agents. Quitting the TUI with **Detach** leaves them running, and the next `dot-agent-deck` shows them again. About 30 seconds after the last client disconnects, if no agent is running and no enabled schedule is registered, the daemon exits. `DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS` sets that window in seconds; `0` disables it.

## Upgrading

Both clients tell you when a newer release exists: the desktop app with an upgrade button at the bottom of its rail and a banner on its Dashboard, the TUI with a notice at the right end of its footer. Each copy on this machine (the CLI and the desktop app) is upgraded the way it was installed, after you confirm (or without asking, with `--yes`):

```bash
dot-agent-deck upgrade           # show the plan, then ask before each upgrade
dot-agent-deck upgrade --check   # only show the plan
```

**Desktop:**

![The Upgrade to v0.47.0 dialog over the Dashboard, whose banner reads DOT Deck (desktop app): update available: v0.47.0 (current: v0.46.0) beside an Upgrade… button, with the upgrade button lit at the bottom of the rail: the plan for the app installed from a .dmg in /Applications, saying what upgrading downloads and checks, below it the plan for the dot-agent-deck CLI installed with Homebrew, saying upgrading runs brew update, then brew upgrade dot-agent-deck, the line The dot-agent-deck CLI here is behind too, so it follows DOT Deck, and the question Upgrade DOT Deck (desktop app) to v0.47.0? with Cancel and Upgrade buttons](/img/self-upgrade-desktop.png)

**TUI:**

![The Upgrade to v0.47.0 dialog over the TUI's dashboard, with the footer's notice dot-agent-deck CLI: update available: v0.47.0 (current: v0.46.0) · u to upgrade at the right end of the command bar: one section for the CLI, a downloaded binary at /home/dev/.local/bin/dot-agent-deck, saying what upgrading downloads and checks, that build provenance will not be checked because the GitHub CLI is not logged in, that a resource collector from a release in the same folder is upgraded too and its systemd user service restarted when it runs that file, and that upgrading does not restart the daemon on this machine, then the question Upgrade dot-agent-deck CLI to v0.47.0? with Cancel selected above Upgrade](/img/self-upgrade-tui.png)

In the desktop app, press **Upgrade…**; in the TUI, press `u` in command mode. Upgrading does not stop the running daemon or its agents: the relaunched desktop app, or the next TUI start, restarts an older daemon onto the new release, asking first when agents are running. What each install method does, the failure messages, what happens to your agents' hooks and the resource collector, and what to do when parts are on different releases are on [Upgrading](upgrading.md).

## Versioning

While the version is `0.x`:

- A change after which an older and a newer build can no longer safely work together bumps the **minor** digit (`0.31.x` → `0.32.0`).
- Features and fixes bump the **patch** digit (`0.31.1` → `0.31.2`).

A minor bump is the cue to upgrade the daemon, the desktop app and the TUI together, and to run `dot-agent-deck remote upgrade` for each [remote](remote-environments.md). Builds that differ only in the patch digit work together.

## Inspecting the local daemon

`dot-agent-deck daemon status` prints what the local daemon is managing. It is read-only: it does not start a daemon, and it changes nothing.

```bash
dot-agent-deck daemon status
```

```text
PANE	AGENT	ROLE	STATUS	TOOL	LABEL	CWD
1	1	lead (orchestrator)	Thinking	-	api	/home/you/src/api
2	2	-	Working	Bash	api	/home/you/src/api
```

The columns are tab-separated (`column -t -s $'\t'` aligns them). `-` means no value.

| Column | Content |
|---|---|
| `PANE` | Pane id; a managed agent sees it as `DOT_AGENT_DECK_PANE_ID`. |
| `AGENT` | The daemon's id for the agent. |
| `ROLE` | The role name for an [orchestration](orchestration.md) pane (with `(orchestrator)` on the start role), `mode:<name>` for an agent still running from a workspace mode started by a release before 0.44.0, `-` otherwise. |
| `STATUS` | `Thinking`, `Working`, `Compacting`, `WaitingForInput` (Needs Input), `Waiting` (a background command the agent started is still running), `Idle`, `Error`, `Blocked`, or `Unknown` for a status this build does not recognise, such as one a newer daemon sends. See [Session statuses](session-management.md#session-statuses). |
| `TOOL` | The name of the tool running now, without its arguments. |
| `LABEL` | The pane's display name. |
| `CWD` | The directory the agent was started in. |

With no agents it prints `no managed agents` and exits 0.

### JSON for scripts

Parse `--json`, not the table. It prints one line; reformatted here:

```bash
dot-agent-deck daemon status --json
```

```json
{
  "schema_version": 2,
  "agents": [
    { "agent_id": "1", "pane_id": "1", "label": "api", "cwd": "/home/you/src/api", "role": "lead (orchestrator)", "status": "Thinking" },
    { "agent_id": "2", "pane_id": "2", "label": "api", "cwd": "/home/you/src/api", "status": "Working", "active_tool": { "name": "Bash" } }
  ]
}
```

- `schema_version` increases when a field is removed or changes meaning. New fields can appear without an increase, so ignore keys you do not recognise.
- Every field except `agent_id` is omitted when it has no value, so read with a fallback, for example `jq -r '.agents[] | "\(.pane_id)\t\(.status // "unknown")\t\(.active_tool.name // "-")"'`.
- With no agents the document is `{"schema_version":2,"agents":[]}` and the exit code is 0.
- Neither form includes prompt text or tool arguments.

### When the daemon is unreachable

The command writes one line to stderr, nothing to stdout, and exits **1**:

```text
daemon status: unavailable (I/O error talking to daemon: No such file or directory (os error 2))   # no daemon has run
daemon status: unavailable (I/O error talking to daemon: Connection refused (os error 111))        # daemon exited, socket left behind
daemon status: unavailable (no response within 3s)                                                # daemon is not answering
```

It waits at most 3 seconds and does not retry. Exit code **2** means the invocation itself was malformed (for example, a binary too old to know `daemon status`). This command covers only the daemon on this machine; each remote has its own (see [Remote Environments](remote-environments.md)).

## Recycling the local daemon

```bash
dot-agent-deck daemon stop
```

- **No daemon running**: prints `no daemon running` and exits 0.
- **Managed agents running**: stopping the daemon stops them, and the next daemon brings back on its own the ones it can ([Interrupted Work → What comes back on its own](interrupted-work.md#what-comes-back-on-its-own)). So `daemon stop` goes ahead when every running agent would come back with its conversation. When some would start over or not come back, it refuses, lists their ids and exits non-zero. Close them first, or pass `--force`.
- **Orchestration roles held**: if the daemon holds [orchestration](orchestration.md) roles whose panes have no live agent, or one that would not come back with its conversation (other than a worker of a `clear = true` role that is between tasks, which the deck would start over on its own), it refuses and lists each pane id, role and orchestration; a role that comes back with its conversation returns to its seat in its team ([Interrupted Work → Teams after a restart](interrupted-work.md#teams-after-a-restart)) and does not hold the stop up. A daemon from a deck version that does not bring teams back refuses for every live role. The daemon keeps role registrations in memory only, so after a forced stop an agent that survives keeps running but can no longer delegate; its card is marked `orphaned` (see [Session statuses](session-management.md#diagnostic-markers-on-a-card)). Let the orchestration finish, or pass `--force` accepting that.
- **The daemon does not answer**: it stops nothing, says `The deck could not check whether a stop is safe, so it stopped nothing.` and exits non-zero. Try again, or pass `--force`.
- **Shutdown**: asks the daemon to stop and waits up to 5 seconds. If it has not stopped, the command exits non-zero; with `--force` it kills the daemon instead.

```bash
dot-agent-deck daemon stop --force   # stops managed agents and strands live orchestrations
```

`dot-agent-deck daemon restart` (also `--force`) runs `daemon stop`. The next `dot-agent-deck` starts a fresh daemon. A daemon that runs as a service stays stopped until the service starts it again ([Run the Daemon as a Service](daemon-service.md#what-the-service-changes)). Both commands act only on this machine's daemon; remotes are covered in [Remote Environments](remote-environments.md).

## Uninstall

```bash
dot-agent-deck daemon stop                     # add --force if it refuses and you accept losing the agents
for agent in claude-code opencode codex devin antigravity; do
  dot-agent-deck hooks uninstall --agent "$agent"
done
brew uninstall dot-agent-deck                  # Homebrew; or delete the downloaded binary, or `nix profile remove`
sudo apt remove agent-deck                     # desktop app on Linux; on macOS delete /Applications/Agent Deck.app
```

Your settings, keybindings, saved workspace and registered remotes are in `~/.config/dot-agent-deck/`, and schedules are in `$XDG_CONFIG_HOME/dot-agent-deck/schedules.toml` when `XDG_CONFIG_HOME` is set to an absolute path (otherwise the same directory). Delete them to remove your configuration too.

## Sections that moved to other pages

These headings moved to other pages; each keeps a pointer here so older links still land.

### When hooks run an older copy

Moved to [Agent Hooks](agent-hooks.md#when-hooks-run-an-older-copy).

### OpenCode 1.x and 2.x

Moved to [Agent Hooks](agent-hooks.md#opencode-1x-and-2x).

### Antigravity CLI

Moved to [Agent Hooks](agent-hooks.md#antigravity-cli).

### Notice a new release

Moved to [Upgrading](upgrading.md#notice-a-new-release).

### Upgrade from the TUI

Moved to [Upgrading](upgrading.md#upgrade-from-the-tui).

### Upgrade with `dot-agent-deck upgrade`

Moved to [Upgrading](upgrading.md#upgrade-with-dot-agent-deck-upgrade).

### What upgrading does for each install method

Moved to [Upgrading](upgrading.md#what-upgrading-does-for-each-install-method).

### Keep the CLI and the desktop app on the same release

Moved to [Upgrading](upgrading.md#keep-the-cli-and-the-desktop-app-on-the-same-release).

### Beta and stable

Moved to [Upgrading](upgrading.md#beta-and-stable).

### When an upgrade fails

Moved to [Upgrading](upgrading.md#when-an-upgrade-fails).

### After upgrading

Moved to [Upgrading](upgrading.md#after-upgrading).

### Your agents' hooks after an upgrade

Moved to [Upgrading](upgrading.md#your-agents-hooks-after-an-upgrade).

### The resource collector after an upgrade

Moved to [Upgrading](upgrading.md#the-resource-collector-after-an-upgrade).

### When the deck, the app and the hooks are on different releases

Moved to [Upgrading](upgrading.md#when-the-deck-the-app-and-the-hooks-are-on-different-releases).
