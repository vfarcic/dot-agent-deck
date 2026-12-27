# Installation

DOT Deck (`dot-agent-deck`) has two clients: the [desktop app](desktop/index.md), and the terminal UI (TUI) in the `dot-agent-deck` binary, which is also the background daemon and the CLI. First [choose a client](#choose-a-client), then install it.

After installing, `dot-agent-deck docs` lists the documentation built into the binary, which matches the installed version, and `dot-agent-deck docs <topic>` prints one page. With only the desktop app on macOS, run the app's copy: `"/Applications/Agent Deck.app/Contents/MacOS/dot-agent-deck" docs`. If `docs` is an unrecognized subcommand, read [deck.devopstoolkit.ai/llms.txt](https://deck.devopstoolkit.ai/llms.txt), which follows the latest release.

## Platform Support

| Platform | Desktop app | Binary (TUI, daemon, CLI) |
|---|---|---|
| Linux amd64 | Yes (`.deb`, for `apt`-based distributions) | Yes |
| Linux arm64 | No | Yes |
| macOS Apple silicon | Yes (`.dmg`) | Yes |
| macOS Intel | No | Yes |
| Windows via WSL | No | Yes, install the Linux binary inside WSL |
| Windows native (x86_64, ARM64) | No | [Preview](windows.md), with known gaps; WSL is the fully supported way |

## Choose a client

Both clients show and control the same agents. If you are an agent installing DOT Deck for someone, ask them whether they want the desktop app, the terminal UI, or both.

| | Desktop app | Terminal UI |
|---|---|---|
| What it is | A native window: one dashboard over the agents of several daemons, local and remote, each agent's terminal a click away | The `dot-agent-deck` binary in your terminal: agent cards beside their live panes, keyboard first, attached to one daemon at a time |
| How to install | [Desktop app](#desktop-app) | [Choose an install method](#choose-an-install-method) |

- **The desktop app alone** needs no other install: it carries its own `dot-agent-deck` binary and starts the daemon from it when you press **Start daemon** ([How the desktop app gets a daemon](#how-the-desktop-app-gets-a-daemon)). On Linux the `.deb` also installs `/usr/bin/dot-agent-deck`, so the terminal UI and the CLI come with it. On macOS the app's copy is not on your `PATH`: install the CLI too if you want the terminal UI or the `dot-agent-deck` command, for example `dot-agent-deck remote add`.
- **The terminal UI alone** is the `dot-agent-deck` binary from any [install method](#choose-an-install-method): the TUI, the daemon and the CLI.
- **Both**: on Linux, the `.deb`. On macOS, install the CLI and the desktop app at the same release; upgrading either offers to upgrade the other ([Keep the CLI and the desktop app on the same release](upgrading.md#keep-the-cli-and-the-desktop-app-on-the-same-release)).

## Desktop app

Releases carry the desktop app as one package per platform, at the same version as the CLI:

| Platform | Asset | Signed |
|---|---|---|
| macOS Apple silicon | `dot-agent-deck-desktop-macos-arm64.dmg` | Signed and notarized, unless the release notes say otherwise |
| Linux amd64 | `dot-agent-deck-desktop-linux-amd64.deb` | Unsigned |

There is no desktop app for Windows yet. Until mid-2027, releases also carry the same two files under their earlier names, `dot-agent-deck-desktop-alpha-*`, with their own `checksums-desktop-alpha.txt`, so that a desktop app installed before the rename still finds its upgrade. Download the names without `alpha`.

Download from the [latest release](https://github.com/vfarcic/dot-agent-deck/releases/latest). Its notes say whether its `.dmg` is signed. A release can ship without one or both desktop packages, so check its assets.

### Verify the download

Check the file's build provenance before installing it (for the unsigned `.deb` it is the only check). It needs the [GitHub CLI](https://cli.github.com/):

```bash
gh attestation verify dot-agent-deck-desktop-macos-arm64.dmg \
  --repo vfarcic/dot-agent-deck \
  --signer-workflow vfarcic/dot-agent-deck/.github/workflows/release.yml
```

Use the name of the file you downloaded. A pass reports a verified attestation. If it does not, do not install the file and do not override any warning your OS raises about it. The same check works on the CLI binaries and on `checksums.txt` and `checksums-desktop.txt`, but not on GitHub's **Source code** archives.

### macOS

1. Open the `.dmg` and drag DOT Deck (`Agent Deck.app`) to **Applications**.
2. Launch DOT Deck from Applications; its file there is `Agent Deck.app`. For a signed release, macOS asks only to confirm opening an app downloaded from the internet.

If macOS reports the app as damaged or from an unidentified developer:

- The release notes say it is signed and notarized: do not override the warning; [report it](https://github.com/vfarcic/dot-agent-deck/issues).
- The notes say it is unsigned: the warning is expected. Once the file passes [the provenance check](#verify-the-download), follow the notes' workaround.

The app's own binary, `/Applications/Agent Deck.app/Contents/MacOS/dot-agent-deck`, is not on your `PATH`. To use `dot-agent-deck` in a terminal, install the CLI too, at the app's version.

### Linux

```bash
curl -fsSL -O \
  https://github.com/vfarcic/dot-agent-deck/releases/latest/download/dot-agent-deck-desktop-linux-amd64.deb
# check it as in "Verify the download", then:
sudo apt install ./dot-agent-deck-desktop-linux-amd64.deb
```

`apt` installs the dependencies (`libwebkit2gtk-4.1-0`, `libgtk-3-0`); `sudo dpkg -i` does not. The package, `agent-deck`, adds **DOT Deck** to the application menu and installs `/usr/bin/dot-agent-deck-desktop` (the app) and `/usr/bin/dot-agent-deck` (the CLI). Launch it from the menu or with `dot-agent-deck-desktop`; remove it with `sudo apt remove agent-deck`.

### How the desktop app gets a daemon

With no daemon running, the Dashboard shows **Daemon disconnected** with **Start daemon**: press it and confirm ([Desktop app → Daemons → Start a daemon from the app](desktop/daemons.md#start-a-daemon-from-the-app)). Or start one yourself: `dot-agent-deck` (the TUI) starts one if none is running, and `dot-agent-deck daemon serve` runs one in the foreground until `Ctrl+C` (on macOS without the CLI, `"/Applications/Agent Deck.app/Contents/MacOS/dot-agent-deck" daemon serve`). Both clients can be open at once.

A daemon with no clients, no agents and no enabled [schedules](scheduled-tasks.md) exits after about 30 seconds, including one just started that nothing has connected to yet; `DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0 dot-agent-deck daemon serve` keeps it up. Quitting the desktop app, or the TUI with **Detach**, leaves agents running; quitting the TUI with **Stop** shuts the daemon down, and the app then shows **Daemon disconnected**.

If you set `DOT_AGENT_DECK_ATTACH_SOCKET` for the TUI, set it in the app's environment too. A **remote** daemon needs the deck installed on its host ([Desktop app → Daemons](desktop/daemons.md#what-a-remote-daemon-must-already-have)).

### Keep the app and the daemon on the same release

When the app and the daemon are on releases that cannot safely work together, the Dashboard shows **Incompatible daemon**, saying which is older; **Technical details** shows both versions for a bug report.

- **With Connect anyway**: the app could misread some of what the daemon reports. Update the older one; **Connect anyway** connects until you quit the app.
- **Without it**: update the older one, then restart the daemon with the matching binary (`dot-agent-deck daemon restart`, then start the TUI or `daemon serve`; see [Recycling the local daemon](#recycling-the-local-daemon)).

For a remote daemon older than the app, press **Upgrade** ([Daemons → Upgrade a remote daemon](desktop/daemons.md#upgrade-a-remote-daemon)). An older daemon on this machine that the app can still work with is restarted onto the app's version, asking first when agents are running ([Upgrade the CLI and the daemon on this machine](desktop/daemons.md#upgrade-the-cli-and-the-daemon-on-this-machine)). Upgrading the CLI and the app together avoids all of this ([Keep the CLI and the desktop app on the same release](upgrading.md#keep-the-cli-and-the-desktop-app-on-the-same-release)).

## Choose an install method

These methods install the `dot-agent-deck` binary: the terminal UI, the daemon and the CLI. The desktop app has its own package ([Desktop app](#desktop-app)).

| Method | Use it when |
|---|---|
| [Homebrew](#homebrew-macos--linux) | macOS or Linux, and `brew` is already installed |
| [Download a binary](#download-binary) | No package manager, or you want a specific release file |
| [Scoop or an `.exe`](windows.md#install-with-scoop) | Native Windows, as a [preview](windows.md) |
| [Nix](#nix) | Nix with flakes, NixOS or home-manager (not Intel macOS) |
| [Build from source](#build-from-source) | Contributing, or a platform with no published binary |

Then [check the install](#verify).

## Homebrew (macOS / Linux)

```bash
brew tap vfarcic/tap
brew install dot-agent-deck
```

Pre-releases are a separate formula: `brew install vfarcic/tap/dot-agent-deck-beta`. The two formulas conflict, so uninstall one before installing the other. On Linux, either also installs the optional `dot-agent-deck-collector` ([CPU, memory and disk per run](telemetry-resources.md)), which does nothing until you start it.

## Download Binary

Release assets are named `dot-agent-deck-<os>-<arch>`:

| Platform | Asset |
|---|---|
| Linux amd64 | `dot-agent-deck-linux-amd64` |
| Linux arm64 | `dot-agent-deck-linux-arm64` |
| macOS Intel | `dot-agent-deck-darwin-amd64` |
| macOS Apple silicon | `dot-agent-deck-darwin-arm64` |

For native Windows, a preview, see [Windows → Install the .exe](windows.md#install-the-exe).

Download yours, make it executable and put it on your `PATH` as `dot-agent-deck`:

```bash
ASSET=dot-agent-deck-linux-amd64   # pick from the table above
mkdir -p ~/.local/bin
curl -fsSL -o ~/.local/bin/dot-agent-deck \
  "https://github.com/vfarcic/dot-agent-deck/releases/latest/download/$ASSET"
chmod +x ~/.local/bin/dot-agent-deck
```

- If `dot-agent-deck --version` reports `command not found`, add `export PATH="$HOME/.local/bin:$PATH"` to your shell's rc file and open a new shell.
- On macOS, if the binary is refused because it was downloaded from the internet, run `xattr -d com.apple.quarantine ~/.local/bin/dot-agent-deck`.
- For a specific release, replace `latest/download` with `download/<tag>`, for example `download/v0.44.0`.

**Optional: check where the file came from**, with the [GitHub CLI](https://cli.github.com/):

```bash
gh attestation verify ~/.local/bin/dot-agent-deck \
  --repo vfarcic/dot-agent-deck \
  --signer-workflow vfarcic/dot-agent-deck/.github/workflows/release.yml
```

It should report a verified attestation. If it does not, delete the file and download it again from the release page.

## Nix

Requires Nix with flakes enabled. The flake builds from source for `x86_64-linux`, `aarch64-linux` and `aarch64-darwin`; on an Intel Mac use Homebrew or a downloaded binary.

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
  # Your nixpkgs must then carry rustc 1.100.1 or newer.
  inputs.dot-agent-deck.inputs.nixpkgs.follows = "nixpkgs";

  # NixOS
  environment.systemPackages = [ inputs.dot-agent-deck.packages.${pkgs.system}.default ];

  # home-manager
  home.packages = [ inputs.dot-agent-deck.packages.${pkgs.system}.default ];
}
```

**Via the overlay**, to reach it as `pkgs.dot-agent-deck` (it builds against your nixpkgs, which needs rustc 1.100.1 or newer):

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
| `package` | package | `pkgs.dot-agent-deck` with the overlay, otherwise this flake's package built against your nixpkgs | The package to install; `inputs.dot-agent-deck.packages.${pkgs.system}.default` builds against the flake's pinned nixpkgs. |
| `settings` | TOML attribute set | `{ }` | Content of `config.toml`. Keys: see [Configuration](configuration.md). No file is written while it is empty. |
| `keybindings` | TOML attribute set | `{ }` | Content of `keybindings.toml`. Actions and key notation: see [Keyboard Shortcuts](keyboard-shortcuts.md#customizing-keybindings). No file is written while it is empty. |

Change `settings` and `keybindings` rather than editing the files or running `dot-agent-deck config set`, because the files are links into the Nix store. The module does not manage `session.toml`, `remotes.toml` or `schedules.toml`, and does not run `dot-agent-deck hooks install`; run that once after the first activation ([Agent hooks](#agent-hooks)).

## Build from Source

Requires Rust 1.100.1 or newer.

```bash
git clone https://github.com/vfarcic/dot-agent-deck.git
cd dot-agent-deck
cargo build --release --locked
```

Copy `target/release/dot-agent-deck` onto your `PATH` rather than running it from `target/`, because agent hooks record the binary's path.

## Verify

```bash
dot-agent-deck --version    # prints: dot-agent-deck <version>
dot-agent-deck --help       # lists the subcommands
dot-agent-deck docs         # lists the embedded documentation topics
```

If another copy comes first on your `PATH`, `command -v dot-agent-deck` shows which one runs.

## Agent hooks

DOT Deck learns each agent's status from hooks it installs into the agent's own configuration, by itself, when the TUI or the daemon starts and before it starts an agent. To install them by hand, for example after moving the binary:

```bash
dot-agent-deck hooks install                    # Claude Code (the default)
dot-agent-deck hooks install --agent opencode   # also codex, devin, antigravity
dot-agent-deck hooks refresh                    # check and update every installed agent's hooks
```

The hooks call the binary by its absolute path, so moving or deleting it breaks them until you install them again. Details, and setup notes for OpenCode 2 and the Antigravity CLI, are on [Agent Hooks](agent-hooks.md).

## How it runs

The first `dot-agent-deck` run starts a per-user background daemon that owns the agents, reached over a Unix socket (`$XDG_RUNTIME_DIR/dot-agent-deck-attach.sock`, or under the system temp directory; `DOT_AGENT_DECK_ATTACH_SOCKET` overrides it), or over a named pipe on native Windows. A [remote](remote-environments.md) host runs its own. Quitting the TUI with **Detach** leaves agents running. About 30 seconds after the last client disconnects, with no agent running and no enabled schedule, the daemon exits; `DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS` sets that window in seconds, `0` disables it.

## Upgrading

Both clients tell you when a newer release exists: the desktop app with a button at the bottom of its rail and a Dashboard banner, the TUI with a notice in its footer. Each copy on this machine is upgraded the way it was installed, after you confirm (or with `--yes`):

```bash
dot-agent-deck upgrade           # show the plan, then ask before each upgrade
dot-agent-deck upgrade --check   # only show the plan
```

**Desktop:**

![The desktop app's Upgrade to v0.47.0 dialog over the Dashboard: the plan for the app installed from a .dmg, then for the CLI installed with Homebrew, and the question Upgrade DOT Deck (desktop app) to v0.47.0? with Cancel and Upgrade buttons](/img/self-upgrade-desktop.png)

**TUI:**

![The TUI's Upgrade to v0.47.0 dialog, with the footer notice dot-agent-deck CLI: update available: v0.47.0 (current: v0.46.0) · u to upgrade: the plan for a downloaded CLI binary, then the question Upgrade dot-agent-deck CLI to v0.47.0? with Cancel selected above Upgrade](/img/self-upgrade-tui.png)

In the desktop app, press **Upgrade…**; in the TUI, press `u` in command mode. Running agents keep running; the relaunched app or the next TUI start moves the daemon onto the new release, asking first when agents are running. The rest is on [Upgrading](upgrading.md).

## Versioning

While the version is `0.x`, a change after which older and newer builds can no longer safely work together bumps the **minor** digit (`0.31.x` → `0.32.0`); features and fixes bump the **patch** digit.

A minor bump is the cue to upgrade the daemon, the desktop app and the TUI together, and to run `dot-agent-deck remote upgrade` for each [remote](remote-environments.md).

## Inspecting the local daemon

`dot-agent-deck daemon status` prints what the local daemon is managing. It starts nothing and changes nothing.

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
| `ROLE` | The [orchestration](orchestration.md) role, with `(orchestrator)` on the start role. |
| `STATUS` | `Thinking`, `Working`, `Compacting`, `WaitingForInput` (Needs Input), `Waiting`, `Idle`, `Error`, `Blocked`, or `Unknown` ([Session statuses](session-management.md#session-statuses)). |
| `TOOL` | The name of the tool running now, without its arguments. |
| `LABEL` | The pane's display name. |
| `CWD` | The directory the agent was started in. |

An agent the deck started again that [waits for your answer](interrupted-work-restore.md#when-an-agent-asks-you-something-first) gets a line under the table: its pane id, then `Started again, and waiting for your answer in its pane.`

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

- `schema_version` increases when a field is removed or changes meaning; new fields can appear without it, so ignore keys you do not recognise.
- Every field except `agent_id` is omitted when it has no value, so read with a fallback, for example `jq -r '.agents[] | "\(.pane_id)\t\(.status // "unknown")\t\(.active_tool.name // "-")"'`.
- `restore_waiting` is `true` for an agent the deck started again that waits for your answer in its pane, and omitted otherwise.
- With no agents it prints `{"schema_version":2,"agents":[]}` and exits 0. Neither form includes prompt text or tool arguments.

### When the daemon is unreachable

The command writes one line to stderr, nothing to stdout, and exits **1**:

```text
daemon status: unavailable (I/O error talking to daemon: No such file or directory (os error 2))   # no daemon has run
daemon status: unavailable (I/O error talking to daemon: Connection refused (os error 111))        # daemon exited, socket left behind
daemon status: unavailable (no response within 3s)                                                # daemon is not answering
```

It waits at most 3 seconds. Exit code **2** means the invocation was malformed (for example, a binary too old to know `daemon status`). It covers only this machine's daemon ([Remote Environments](remote-environments.md)).

## Recycling the local daemon

```bash
dot-agent-deck daemon stop
```

- **No daemon running**: prints `no daemon running` and exits 0.
- **Managed agents running**: it goes ahead when every running agent would come back with its conversation ([Interrupted Work → What comes back on its own](interrupted-work.md#what-comes-back-on-its-own)). When some would start over or not come back, it refuses, lists their ids and exits non-zero. Close them first, or pass `--force`.
- **Orchestration roles held**: it refuses for roles whose panes have no live agent or would not come back with their conversation (other than an idle worker of a `clear = true` role), listing each pane id, role and orchestration. A role that comes back returns to its seat ([Interrupted Work → Teams after a restart](interrupted-work.md#teams-after-a-restart)). After a forced stop, an agent that survives can no longer delegate and its card is marked `orphaned` ([Diagnostic markers on a card](session-management.md#diagnostic-markers-on-a-card)). Let the orchestration finish, or pass `--force` accepting that.
- **The daemon does not answer**: it says `The deck could not check whether a stop is safe, so it stopped nothing.` and exits non-zero. Try again. If it still does not answer, pass `--force`: that stops nothing either, but prints the command that ends the daemon, such as `kill 1234`. Run that command.
- **Shutdown**: waits up to 5 seconds for the daemon to stop, then exits non-zero; with `--force` it kills the daemon instead.

```bash
dot-agent-deck daemon stop --force   # stops managed agents and strands live orchestrations
```

`dot-agent-deck daemon restart` (also `--force`) runs `daemon stop`; the next `dot-agent-deck` starts a fresh daemon. A daemon run as a service stays stopped until the service starts it ([Run the Daemon as a Service](daemon-service.md#what-the-service-changes)). Both act only on this machine's daemon ([Remote Environments](remote-environments.md)).

## Uninstall

```bash
dot-agent-deck daemon stop                     # add --force if it refuses and you accept losing the agents
for agent in claude-code opencode codex devin antigravity; do
  dot-agent-deck hooks uninstall --agent "$agent"
done
brew uninstall dot-agent-deck                  # Homebrew; `scoop uninstall dot-agent-deck` on Windows; or delete the downloaded binary, or `nix profile remove`
sudo apt remove agent-deck                     # desktop app on Linux; on macOS delete /Applications/Agent Deck.app
```

On native Windows, run the `daemon stop`, `hooks uninstall` and uninstall commands one at a time: the loop is for a Unix shell. To remove your configuration too, delete `~/.config/dot-agent-deck/` (`%APPDATA%\dot-agent-deck` on native Windows; settings, keybindings, saved workspace, remotes) and, when `XDG_CONFIG_HOME` is set, `$XDG_CONFIG_HOME/dot-agent-deck/schedules.toml`.

## Sections that moved to other pages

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
