# Windows

DOT Deck (`dot-agent-deck`) runs on Windows in two ways: inside WSL, which is the fully supported way, and as a native Windows program, which is a **preview**. The preview is the terminal UI, the daemon and the CLI; there is no desktop app for Windows. Install it with `scoop install dot-agent-deck` ([Install with Scoop](#install-with-scoop)) and start it with `dot-agent-deck`.

**What "preview" means here:** the Windows builds are tested automatically, but nobody has used them on a real Windows desktop yet. Where this page says something is "not tried yet", it is built to work and has not been seen working. Please [report](https://github.com/vfarcic/dot-agent-deck/issues) what works and what does not.

## WSL or native Windows

| | Inside WSL | Native Windows (preview) |
|---|---|---|
| Support | The same as on Linux | Preview, with the gaps on this page |
| Install | The [Linux binary](installation.md#download-binary), inside WSL | [Scoop](#install-with-scoop) or the [`.exe`](#install-the-exe) |
| Agents | The ones the deck supports on Linux | See [Which agents work on native Windows](#which-agents-work-on-native-windows) |
| Orchestrations, workflows and getting agents back after a restart | Yes | [Not yet](#what-native-windows-does-not-do-yet) |

Choose WSL unless your agents have to run as Windows programs. To use it, install [WSL](https://learn.microsoft.com/en-us/windows/wsl/install) and follow the Linux steps in [Installation](installation.md) inside it.

## Install with Scoop

In PowerShell, with [Scoop](https://scoop.sh) installed:

```powershell
scoop bucket add vfarcic https://github.com/vfarcic/scoop-bucket
scoop install dot-agent-deck
```

It installs the x86_64 or the ARM64 build to match your machine. The ARM64 build is checked only for starting and reporting its version: the deck's tests have not run on ARM64. Pre-releases are a separate app, `dot-agent-deck-beta`.

Install without `--global` if you want the daemon to start when you log on: `dot-agent-deck daemon install` refuses a copy installed with `scoop install --global`, because other users of the computer can change files there ([Run the Daemon as a Service → Windows](daemon-service.md#windows)). To upgrade, see [Upgrade a Scoop install on Windows](upgrading.md#upgrade-a-scoop-install-on-windows).

## Install the .exe

Download the file for your machine from the [latest release](https://github.com/vfarcic/dot-agent-deck/releases/latest):

| Machine | Asset |
|---|---|
| Windows x86_64 | `dot-agent-deck-windows-amd64.exe` |
| Windows ARM64 | `dot-agent-deck-windows-arm64.exe` |

Save it as `dot-agent-deck.exe` in a folder in your user profile, for example with PowerShell:

```powershell
$dir = "$env:LOCALAPPDATA\Programs\dot-agent-deck"
New-Item -ItemType Directory -Force $dir
Invoke-WebRequest -OutFile "$dir\dot-agent-deck.exe" `
  "https://github.com/vfarcic/dot-agent-deck/releases/latest/download/dot-agent-deck-windows-amd64.exe"
```

Then add that folder to your user `Path` (Settings → System → About → Advanced system settings → Environment Variables) and open a new terminal. `dot-agent-deck --version` prints the version.

**The `.exe` is not signed, so Windows may warn before it runs it.** Check where the file came from first, with the [GitHub CLI](https://cli.github.com/), and run it only if this reports a verified attestation:

```powershell
gh attestation verify "$env:LOCALAPPDATA\Programs\dot-agent-deck\dot-agent-deck.exe" `
  --repo vfarcic/dot-agent-deck `
  --signer-workflow vfarcic/dot-agent-deck/.github/workflows/release.yml
```

## Which agents work on native Windows

None of these has been tried on a Windows desktop yet. "Should" means the deck is built to do it there.

| Agent | Starts | Shows its status on the card |
|---|---|---|
| Claude Code | Should | Should, with Claude Code 2.1.139 or newer |
| OpenCode | Should | Should |
| Pi | Should | Only after you [set `PI_CODING_AGENT_DIR`](#pi-on-native-windows) |
| Codex | **No** | No |
| Devin | Should | **No** |
| Antigravity | Should | **No** |

An agent without status still has its card and its pane, and you can work with it there. The card does not tell you when the agent is working, waiting for you or finished.

- **Claude Code**: `claude --version` shows which one you have. If it is older than 2.1.139, update it and run `dot-agent-deck hooks install --agent claude-code` once.
- **Codex**: its pane ends with ``Error: `dot-agent-deck wrap` is not supported on this platform yet.`` Use WSL.
- **Devin and Antigravity**: the deck does not install their hooks on Windows.

### An agent does not start

Give the deck the name you type in a terminal, such as `claude` or `opencode`; that works for an agent you installed with npm too. If the deck says that the command `was not found`, the agent is not in a folder on your `Path`, or its installer put only a script there that Windows cannot run. Install the agent, or give the deck the full path to its `.exe` or `.cmd`. After you change `Path`, restart the daemon from a new terminal with `dot-agent-deck daemon restart`.

### Pi on native Windows

The deck reads Pi's status through an extension it puts in Pi's folder, and on Windows it needs to be told where that folder is. Set it once, then open a new terminal and restart the daemon with `dot-agent-deck daemon restart`:

```powershell
setx PI_CODING_AGENT_DIR "$env:USERPROFILE\.pi\agent"
```

## What native Windows does not do yet

- **Orchestrations and workflows**, a team of agents started together, are not supported. The TUI does not stop you from opening one, but do not rely on it.
- **Getting agents back after a restart**: when the daemon restarts, its agents are gone. The deck neither brings them back by itself nor restores one you pick, and it cannot send a [saved task](interrupted-work.md#send-saved-task). Finish your agents' work before you stop or upgrade the deck.
- **Host metrics**: the **Host of this deck** overlay says `Host metrics are not available from this deck.`
- **Token counts and costs in telemetry**: agent runs are [exported](telemetry.md), without what they used.
- **Background commands** an agent leaves running are not counted, so its card does not read **Waiting** for them.
- **The desktop app.**

## Remote machines from native Windows

From native Windows you can work with a deck on a Linux or macOS machine. `dot-agent-deck connect` and `dot-agent-deck remote add`, `remote upgrade` and `remote doctor` use the `ssh` on your `Path`, such as the OpenSSH client that comes with Windows. They are not tried yet.

- **`dot-agent-deck remote test` does not work on Windows.** It answers `Remote daemons are not supported on this platform yet.` Check the remote with `dot-agent-deck connect <name>` instead.
- **`dot-agent-deck remote setup`** starts an agent that adds the machine for you, but its last step is that same test, which fails. Add the machine with `dot-agent-deck remote add` ([Remote Environments](remote-environments.md)).
- **A native Windows machine cannot be the remote.** Use WSL or a Linux or macOS machine as the host.

## What behaves differently on native Windows

- **Commands run in `cmd.exe`.** When an agent's command has more than one word, `cmd.exe` on the daemon's machine runs it (or the shell `%COMSPEC%` names), not PowerShell. PowerShell aliases, functions and `$env:` variables do not work in it. Put a path or an argument that contains spaces in double quotes. A double quote inside a variable expression, such as `%NAME:"=%`, does not work. A command must be one line: the deck refuses a longer one, because `cmd.exe` would run only the first line. Put `&&` between the commands, or put them in a `.cmd` file.
- **A program in the project folder needs its path.** `cmd.exe` normally runs a program from the current folder before one on your `Path`; for an agent's command, and for what the agent then runs through `cmd.exe`, the deck turns that off, so that a program in a downloaded project does not run in place of your agent. Write `.\build.cmd`, not `build.cmd`.
- **Stopping an agent is abrupt.** The deck asks the agent to stop first, but the request often cannot reach it on Windows, so after about three seconds the deck ends it and what it started. Let an agent finish saving before you close it.
- **A process can outlive its agent.** A process the agent starts in its very first moments can keep running after you close the agent. End it in Task Manager.
- **Copying.** Text you select in the TUI goes to the Windows clipboard. Over `dot-agent-deck connect` it reaches your clipboard only through the terminal, so use Windows Terminal; the older console window may ignore it.

## Who else can reach your deck

The deck belongs to your Windows account, not to one sign-in: if you are signed in twice, for example at the desk and over Remote Desktop, both sessions use the same daemon and see the same agents.

Another ordinary user of the computer cannot connect to your daemon, so they cannot read or control your agents through it, and your deck refuses to talk to a daemon another user runs in its place. Such a user can stop your deck from starting, by taking its names first. The daemon then reports that the named pipe `already exists — another daemon (or another user) holds it`: check for a daemon of your own with `dot-agent-deck daemon status`, and if there is none, ask the other user or an administrator.

This protects the connection, not your files. Keep `dot-agent-deck.exe`, the deck's configuration and any folder you set with `DOT_AGENT_DECK_STATE_DIR` where only you and administrators can change files, such as your user profile. `dot-agent-deck daemon install` refuses a program that someone else could replace, but the deck does not check this on Windows when it installs an agent's hooks: if another user can replace `dot-agent-deck.exe`, your agents run their program as you.
