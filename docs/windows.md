# Windows

DOT Deck (`dot-agent-deck`) runs on Windows in two ways: inside WSL, which is the fully supported way, and as a native Windows program, which is a **preview**. The preview is the terminal UI, the daemon and the CLI; there is no desktop app for Windows. Install it with `scoop install dot-agent-deck` ([Install with Scoop](#install-with-scoop)) and start it with `dot-agent-deck`.

**What "preview" means here:** the Windows builds are tested automatically, and the main parts were tried on a Windows machine, with agents that were not signed in. Nobody has used them for daily work yet. Please [report](https://github.com/vfarcic/dot-agent-deck/issues) what works and what does not.

## WSL or native Windows

| | Inside WSL | Native Windows (preview) |
|---|---|---|
| Support | The same as on Linux | Preview, with the gaps on this page |
| Install | The [Linux binary](installation.md#download-binary), inside WSL | [Scoop](#install-with-scoop) or the [`.exe`](#install-the-exe) |
| Agents | The ones the deck supports on Linux | See [Which agents work on native Windows](#which-agents-work-on-native-windows) |
| Teams of agents, and getting agents back after a restart | Yes | Yes, with [limits for teams](#teams-of-agents-on-native-windows) and [for getting agents back](#getting-agents-back-on-native-windows) |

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

| Agent | Starts | Shows its status on the card |
|---|---|---|
| Claude Code | Yes | Yes, with Claude Code 2.1.139 or newer |
| OpenCode | Yes, see below for an empty screen | Yes |
| Pi | Yes | [Yes](#pi-on-native-windows) |
| Codex | Yes | Yes |
| Devin | Not tried yet | **No** |
| Antigravity | Not tried yet | Should, not tried yet |

An agent without status still has its card and its pane, and you can work with it there. The card does not tell you when the agent is working, waiting for you or finished.

- **Claude Code**: `claude --version` shows which one you have. If it is older than 2.1.139, update it and run `dot-agent-deck hooks install --agent claude-code` once.
- **Codex** gets the deck's notices only when it is 0.175.0 or later on a Windows whose console supports pasting into it, runs as `codex.exe`, and binds none of the notice's letters; otherwise its card says why, and it takes its messages at your next prompt ([troubleshooting](troubleshooting-messages.md#a-codex-card-on-windows-says-the-deck-cant-type-its-notice)). After its pane changes size, a message for Codex, such as a worker's report, can wait, for example when you dismissed the notice `⚠ 1 warning · f2 to view` in its last row. Send Codex a prompt and it takes its messages then, or restart it. When you run `dot-agent-deck wrap -- codex` yourself with a part of its output redirected to a file, that part still goes to the console.
- **Devin**: the deck does not install Devin's hooks on Windows yet, so Devin's card shows no status. `dot-agent-deck hooks install --agent devin` says so and writes nothing.
- **Antigravity**: the deck installs its hooks into `%USERPROFILE%\.gemini\config\hooks.json`. On macOS and Linux the card also shows the final reply of a finished turn; on Windows it does not.
- **OpenCode** can stay on an empty screen when it starts, because an install of its own stopped half way. Close the agent, delete `node_modules` in OpenCode's config folder (`%USERPROFILE%\.config\opencode`) if it is there, run `npm install @opencode-ai/plugin@<version>` in that folder with the version `opencode --version` prints, and start the agent again.

### An agent does not start

Give the deck the name you type in a terminal, such as `claude` or `opencode`; that works for an agent you installed with npm too. If the deck says that the command `was not found`, the agent is not in a folder on your `Path`, or its installer put only a script there that Windows cannot run. Install the agent, or give the deck the full path to its `.exe` or `.cmd`. After you change `Path`, restart the daemon from a new terminal with `dot-agent-deck daemon restart`.

### Pi on native Windows

The deck reads Pi's status through an extension it puts in Pi's folder, `%USERPROFILE%\.pi\agent`, or the folder `PI_CODING_AGENT_DIR` names. There is nothing to set up. If you install Pi while the deck is running, restart the daemon with `dot-agent-deck daemon restart`.

### Pasting text

Text you paste arrives as one paste, however many lines it has, and is not sent until you press Enter. A paste into one of the deck's own fields, such as the name in the New Agent form, becomes one line. When you reach a Windows machine over ssh from Windows Terminal, the deck cannot tell a paste of fewer than 20 characters from typing, so a line break in one counts as Enter. The old Windows console window marks the start and the end of a paste, and the deck reads those marks, so there it does not go by the number of characters. If the connection stops for more than 5 seconds in the middle of such a paste, the deck hands on what has come; a line break after that which arrives on its own can count as Enter. At the Windows machine itself only one short line, under 10 characters with a line break at its end, is taken for typing, so pasting it can send it.

## Teams of agents on native Windows

[Orchestrations](orchestration.md), teams of agents started together, work as on macOS and Linux: start one from the New Agent form, with `dot-agent-deck dispatch --orchestration` or on a schedule.

- **Write role commands for `cmd.exe`.** `%NAME%` and double quotes work in a role's `command`; `$NAME`, single quotes and `exec` do not. A command that works on every system is the agent's name with its options, such as `claude --model sonnet`.
- **Keep the project in a folder of this computer, on a disk formatted with NTFS.** A team starts neither in a network folder or a drive connected to one, nor in `\\wsl.localhost`, nor on a FAT or exFAT disk such as many USB sticks, and the path may have at most 258 characters. The deck says which of these it is. For a project inside WSL, run the deck in WSL. The deck does not start a saved team in such a place either: it says why and keeps the team, so move the project and open the deck again.
- **A single agent does start in a network folder or on a FAT disk.** In a folder whose path starts with `\\`, its command must be one program with its options, such as `claude --model sonnet`. For a longer command line, a `.cmd` file or a pane without a command, the deck says `connect the share to a drive letter, …`: do that with `net use Z: \\server\share` and start the agent in `Z:`.
- **`the deck cannot keep other accounts from changing` the project's `.dot-agent-deck` folder** usually means that another account made it. Delete or rename that folder and start the team again.
- **`prepare the orchestration again`** means that the project folder or its configuration changed while the team was starting. Start the team again.

## Getting agents back on native Windows

When the deck restarts, after an upgrade or a crash for example, it brings your agents and teams back with their conversations, as on macOS and Linux. [Interrupted work](interrupted-work.md) lists what did not come back and offers to restore it.

- **After "Shut down", agents may come back by themselves at your next sign-in.** With Fast Startup, which many PCs have turned on, Windows does not count shutting down as a restart. After **Restart** they are listed for you to restore instead. To leave them listed every time, run `dot-agent-deck config set daemon.restore_after_restart false`.
- **`where claude` lists a program of the deck first** when you run it in one of the deck's panes. The deck starts your agents through small programs of the same name, in `%LOCALAPPDATA%\dot-agent-deck\telemetry\bin`; each one starts the agent you installed.
- **`Won't come back after a restart: the deck's launcher could not be set up or was removed; the deck's log says more. Restart the deck to set it up again.`** on a card means that those programs are missing, for example because an antivirus program took them away. The agent itself works. Allow that folder in your antivirus program, restart the deck, and start the agent again.
- **`not started through …: an argument holds a line break`**, **`… an argument has a quote with a blank after it`**, or that the arguments are too long, means that the agent is started by a batch file that is not npm's own (pnpm's, yarn's, an older npm's or one of your own), with text on its command line that it cannot pass on safely. A quote with a blank after it could reach the agent as more than one argument. Install the agent with npm, put the agent's `.exe` on your `Path`, or put the text in a file and have the agent read that.
- **`… can be changed by …, so the deck did not bring this agent back on its own`** in Interrupted work means that another account on the computer can change the agent's folder or a folder above it; the message names the folder and the account. `Authenticated Users` means every user of the computer: that is so for each folder made directly under `C:\` or `D:\`, such as `C:\shop`, and every folder inside it, until you close it; folders in your user folder are not open like that. You can always restore the agent yourself. To have the deck do it, keep your projects in your user folder, or close the named folder to that account: in its **Properties**, under **Security** and **Advanced**, disable inheritance and remove that account. For `Authenticated Users` you can do the same in a terminal: `icacls C:\shop /inheritance:d`, then `icacls C:\shop /remove:g *S-1-5-11 /T`. After that, the deck no longer holds agents back because of that folder.
- **`The deck runs as administrator, and as far as it knows this agent did not`**: a deck you start as administrator, or as an administrator over ssh, does not give that right to agents that did not have it. Restore them yourself, or start the deck as you usually do.

## What native Windows does not do yet

- **The load average**: the **Host of this deck** overlay shows the disks and the memory, and **Load per core** reads `unknown`, because Windows has no load average.
- **Background commands** an agent leaves running are not counted, so its card does not read **Waiting** for them.
- **Text you typed into an agent's box and did not send** holds the deck's messages back until you send a prompt, as on macOS.
- **The desktop app.**

## Remote machines from native Windows

From native Windows you can work with a deck on a Linux or macOS machine: `dot-agent-deck remote add` registers it and `dot-agent-deck connect` opens it, as in [Remote Environments](remote-environments.md). They use the `ssh` on your `Path`, such as the OpenSSH client that comes with Windows. Run them in a terminal on the Windows desktop: typed inside an ssh session, `remote add` can hang.

- **`remote test` needs a recent release on the remote machine.** With an older one it says `Run: dot-agent-deck remote upgrade <name>`.
- **`remote test` does not run through a jump host**: it stops and says so. Test such a deck from Linux or macOS.
- **Give an identity file by its full path**, such as `C:\Users\you\.ssh\id_ed25519`. A relative path, or one such as `C:id_ed25519`, is refused.
- **`remote doctor` reads SKIP for six checks** about ssh port forwarding and the remote ssh server's settings for it, which a connection from Windows does not use.

## A native Windows machine as the remote

From Linux, macOS or Windows, `dot-agent-deck connect` can open the terminal UI of a deck on a native Windows machine. The desktop app cannot reach a Windows deck yet.

1. On the Windows machine, install the deck, for example [with Scoop](#install-with-scoop). `remote add` and `remote upgrade` do not install one there.
2. Leave the ssh server's shell at `cmd.exe`, its default. `remote add` refuses a machine whose shell is PowerShell, and says how to switch it back.
3. From your machine, run `dot-agent-deck remote add <name> <user>@<host> --service`. It registers the deck the Windows machine finds first on its `Path`, installs the hooks there and, with `--service`, sets the daemon up to start at logon.
4. Run `dot-agent-deck remote test <name>`, then `dot-agent-deck connect <name>`.

- **No daemon runs there**: a daemon started over ssh would end with the ssh session, so the deck does not start one. Run `dot-agent-deck daemon install` on the Windows machine.
- **`remote test` says the deck could not be started**: install it there, or run `remote add` again when it has moved. If the machine itself changed, for example from Linux to Windows, `remote test` notices and corrects your deck list.
- **The deck's folder there** may have only letters, digits, spaces and `._+-\()` in its path.

## What behaves differently on native Windows

- **Commands run in `cmd.exe`.** When an agent's command has more than one word, `cmd.exe` on the daemon's machine runs it (or the shell `%COMSPEC%` names), not PowerShell. PowerShell aliases, functions and `$env:` variables do not work in it. Put a path or an argument that contains spaces in double quotes. A double quote inside a variable expression, such as `%NAME:"=%`, does not work. A command must be one line: the deck refuses a longer one, because `cmd.exe` would run only the first line. Put `&&` between the commands, or put them in a `.cmd` file.
- **A program in the project folder needs its path.** `cmd.exe` normally runs a program from the current folder before one on your `Path`; for an agent's command, and for what the agent then runs through `cmd.exe`, the deck turns that off, and so does `dot-agent-deck wrap` when you run it yourself, so that a program in a downloaded project does not run in place of your agent. Write `.\build.cmd`, not `build.cmd`.
- **Stopping an agent is abrupt.** The deck cannot ask an agent to finish on Windows. When you close one, the deck waits a few seconds and then ends it and what it started. Let an agent finish saving before you close it.
- **What an agent leaves running ends with the daemon.** A development server an agent started and left in the background ends when you close that agent, and also when the daemon stops, restarts or crashes. Start a server you want to keep in a terminal outside the deck.
- **Restart the deck from outside it.** A TUI you start in a shell pane of the deck, and a daemon started in a pane, end with that pane. So when a TUI in a pane finds a daemon of another version, it does not restart it: it says `Nothing was stopped` and asks you to run it from a terminal outside the deck.
- **A process can outlive its agent.** A process the agent starts in its very first moments can keep running after you close the agent. End it in Task Manager.
- **`TERM` is `xterm-256color` in a pane**, as in a Unix terminal, unless you set `TERM` yourself. Windows sets none, and some agents then draw a simpler screen that the deck cannot read.
- **Copying.** Text you select in the TUI goes to the Windows clipboard. Over `dot-agent-deck connect` it reaches your clipboard only through the terminal, so use Windows Terminal; the older console window may ignore it.

## Who else can reach your deck

The deck belongs to your Windows account, not to one sign-in: if you are signed in twice, for example at the desk and over Remote Desktop, both sessions use the same daemon and see the same agents.

A deck you start as administrator is the exception: only programs that also run as administrator can connect to it, because its agents run with those rights. A TUI or a `dot-agent-deck daemon stop` in an ordinary terminal then says `Windows refused access to the deck`. Start the TUI from an administrator terminal too, or stop the deck there with `dot-agent-deck daemon stop` and start it again from an ordinary one, which is the better choice unless an agent needs administrator rights. A deck started over ssh by an administrator runs as administrator.

The other way round is allowed: a TUI or a command you run as administrator can use the deck you started without those rights. It trusts whatever program of yours answers as the deck, and while no deck runs, any program you run could take that place. Such a program would see what you type into the administrator TUI and what its commands send, and decide what they show. `dot-agent-deck daemon stop --force` ends a process only when it is yours and is a `dot-agent-deck` program; otherwise it names what it found and ends nothing. To avoid the question, start the deck and everything that connects to it with the same rights.

Another ordinary user of the computer cannot connect to your daemon, so they cannot read or control your agents through it, and your deck refuses to talk to a daemon another user runs in its place. Such a user can stop your deck from starting, by taking its names first. The daemon then reports that the named pipe `already exists — another daemon (or another user) holds it`: check for a daemon of your own with `dot-agent-deck daemon status`, and if there is none, ask the other user or an administrator.

This protects the connection, not your files. Keep `dot-agent-deck.exe`, the deck's configuration and any folder you set with `DOT_AGENT_DECK_STATE_DIR` where only you and administrators can change files, such as your user profile. `dot-agent-deck daemon install` refuses a program that someone else could replace, and so does `dot-agent-deck hooks install`: it skips such a copy for one only you can change, and fails, naming the file or folder and who can change it, when there is none. For Codex and Antigravity, whose hooks run in `cmd.exe`, it also refuses a deck whose path holds `%` or `!`, which `cmd.exe` would expand into another path, and leaves the agent's hook file as it was; install the deck in a folder without those characters.
