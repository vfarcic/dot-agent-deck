# Native Windows

The command-line deck (the TUI, the daemon and the CLI) builds, runs and is tested on Windows, and **nothing is published for it**: releases build no Windows `.exe`, and the user docs say that native Windows is not supported and WSL is the way. That is the maintainer's decision of 2026-12-16 for PRD [#164](https://github.com/vfarcic/dot-agent-deck/issues/164): keep the code, and turn publishing on in a pull request of its own once the gaps below are closed.

**The Scoop manifests are still in the bucket.** Releases up to v0.52.3 updated them in `vfarcic/scoop-bucket`, each time naming a Windows file that release did not have, so `scoop install dot-agent-deck` fails. Since PR [#2857](https://github.com/vfarcic/dot-agent-deck/pull/2857) releases no longer update them, and they stay as the last release that did left them.

`WINDOWS_BUILDS_PUBLISHED` in `src/self_upgrade/detect.rs` is the program's switch. While it is `false`, a copy running on Windows is one somebody built, so the upgrade dialog and `dot-agent-deck upgrade` say that no Windows builds are published instead of naming a file or a Scoop package. `windows_builds_are_published_everywhere_or_nowhere` in `xtask/linkage-check/src/release_workflow_wiring.rs` fails when the switch, the release's Windows legs, its Scoop steps and the CI job that goes with them do not agree.

## Try a Windows build

- **Build it** on Windows: `cargo build --release`, then `target\release\dot-agent-deck.exe`. A clone needs its symlinks first ([Windows symlinks](windows-symlinks.md)).
- **Or take one from CI**, without a Rust toolchain: `gh workflow run ci.yml --ref <branch> -f linux_jobs=false -f build_macos=false`, then `gh run download <run-id> -n dot-agent-deck-x86_64-pc-windows-msvc-attempt-1` (or `aarch64`). It is kept for 7 days and reports the version `0.0.0-windows-release-check.<run-id>` ([Where `build-windows-release` runs](ci-on-demand.md#where-build-windows-release-runs)).

## Turning publishing on

### What has to work first

- **Agents that come back after a restart**, with the real agents on a Windows machine: CI brings back stand-ins. Check that each of Claude Code and Codex comes back with its conversation, that `claude doctor`, `claude update` and Codex's own update find the agent's files rather than the deck's program of the same name, and that the antivirus leaves `%LOCALAPPDATA%\dot-agent-deck\telemetry\bin` alone. Fast Startup needs a PC, since a cloud machine does not have it.
- **Codex** on a Windows desktop: `dot-agent-deck wrap` runs on Windows and its CI tests pass (`tests/windows_wrap.rs`), with stand-ins for Codex. A real Codex ran under it on a Windows 11 machine on 2026-12-20, with a stand-in for the model service; a run with a real sign-in is left.
- **Remote machines to and from Windows**: `remote add`, `remote test`, `remote doctor` and `connect` with a Windows laptop, and with a Windows machine as the remote, pass their CI tests with stand-ins for `ssh` and for `cmd.exe`. A first run against a real Windows OpenSSH client and server (2026-12-20) found that no deck command started on a Windows remote. That is fixed, and the items it blocked passed the same day with a build that has the fix.
- **The VM checklist**, gone through by a person on a real Windows 11 machine and a Windows OpenSSH server. It covers the remote machine items above, `daemon install` and `hooks install` over ssh, Codex under `wrap`, Antigravity's hooks, the measurement Devin's gap waits for, and a deck under a folder with a space in its name. It is in the body of PRD #164's pull request that brought remote machines, Codex and Antigravity to Windows. Read five of its items as follows, because the text there is wrong or out of date: closing the terminal leaves Codex running, as W3 says and item 10 does not; item 15 records `windows-amd64`, not `windows`; item 26 reads six SKIP, not seven; and in item 40 `remote add` gives up after the 10 seconds ssh may take to connect, while the overall time limit is `connect`'s and `remote doctor`'s.
- **The desktop checklist**, gone through by a person on a real Windows desktop. It is in the body of PR [#2857](https://github.com/vfarcic/dot-agent-deck/pull/2857), under "For a person with a Windows desktop". Its items marked (release) need a published release, so a pre-release is the way to do those.
- **`build-windows-release` green** on a fresh dispatch. Nothing runs it in between, so this is the first step: it is the one job that builds ARM64 and links the C runtime in.

### What to change

One pull request, because the check above refuses a part of it. The exact workflow text is in that test file, in `WINDOWS_AMD64_LEG`, `WINDOWS_ARM64_LEG`, `WINDOWS_BUILD_STEP` and `SCOOP_STEPS`, and the functions beside them show where it goes; the checks on the Windows release already run on that text.

1. `src/self_upgrade/detect.rs`: `WINDOWS_BUILDS_PUBLISHED` to `true`. Read the comments on it and on `Platform` again.
2. `.github/workflows/release.yml`, job `build`: the two Windows legs, the Windows build step before **Package**, `shell: bash` on **Package**, and `&& runner.os != 'Windows'` on the plain **Build** step. Give the Rust cache step `if: runner.os != 'Windows'`, because `ci.yml` proves these legs without a cache. A failed Windows leg then stops the Linux and macOS release too.
3. `.github/workflows/release-publish.yml`, job `publish`: the two Scoop steps after the Homebrew ones (they moved there from `release.yml`'s `finalize` with issue #2878). They need the `SCOOP_BUCKET_TOKEN` secret, so check that it is still registered and valid. The first release that runs them replaces the manifest in `vfarcic/scoop-bucket`, which until then names a Windows file its release does not have.
4. `.github/workflows/ci.yml`: `build-windows-release` on pushes to `main` again.
5. The comments that say nothing is published: those two workflows, `.github/actions/windows-release-build/action.yml`, `.github/scripts/verify-baked-version.sh`, `Taskfile.yml`, `xtask/linkage-check/src/release_channel_vars.rs`, `src/platform/fsperm/mod.rs` and the `daemon install` help in `src/main.rs`.
6. The user docs: move [the user page below](#the-user-page-for-a-release-that-has-windows-builds) to `docs/windows.md`, with its service and upgrade parts in `docs/daemon-service.md` and `docs/upgrading.md`, and add it to `docs/published.toml`, `xtask/site/src/bundles.rs` and `xtask/docs-eval/questions.toml`. Then the platform statements in `README.md`, `site/landing/index.html`, `docs/installation.md`, `docs/getting-started.md`, `docs/remote-environments.md`, `docs/remote-requirements.md`, `docs/interrupted-work.md`, `docs/interrupted-work-restore.md`, `docs/session-management.md`, `docs/configuration-environment.md`, `docs/agent-hooks.md` and `docs/troubleshooting-agents.md`. Commit [`2d6214ac1`](https://github.com/vfarcic/dot-agent-deck/commit/2d6214ac1) in PR #2857 has all of them as they were written for a published preview.
7. The maintainer docs: this page, [`ci-on-demand.md`](ci-on-demand.md), [`self-upgrade.md`](self-upgrade.md#windows), [`desktop-gui.md`](desktop-gui.md), [`windows-symlinks.md`](windows-symlinks.md), CLAUDE.md rule 5, and the `tag-release` and `publish-docs` skills where they list what a release publishes.
8. `changelog.d/164.feature.md`: the Windows builds are new to users then, and so are the parts of the deck made to work there.

## The console window at logon

When the logon task starts the daemon, a console window shows for about 0.2 seconds (seen on Windows 11, 2026-12-20): Windows gives a console program a window before its first line runs, and `src/daemon_supervise.rs` lets go of it as soon as it can. **It stays that way**, because each way around it found so far costs more than the flash:

- **The `consoleAllocationPolicy` manifest entry** set to `detached` ([Microsoft's page](https://learn.microsoft.com/windows/console/console-allocation-policy)) is the cleanest one. It needs Windows 11 24H2 and older versions ignore it, and a deck started from Explorer or the Start menu would get no console either, so the TUI would have to allocate its own. Whoever takes it up has to try on a real machine: the logon task, a start from Explorer and the Start menu, a start from `cmd.exe`, PowerShell and Windows Terminal, and `wrap` in a pane.
- **`conhost.exe --headless`** is undocumented, and the supervisor letting go of its console could end it.
- **A second `.exe` without a console** is one more file for the release, the Scoop manifest and the self-upgrade to carry.
- **Running the task whether or not the user is logged on** puts the daemon in another session, without the user's desktop and saved credentials.
- **A script that starts the deck hidden** needs `wscript`, which Microsoft is retiring, or PowerShell, which shows a window itself.

The task's `<Hidden>` setting hides the task in Task Scheduler's list, not its window.

## The folder a team starts in

Preparing a team publishes its instructions into the project, and each role starts only in the folder that was prepared. `src/project_resolve.rs` and `src/orchestrator_context.rs` hold that on Unix with operations relative to an open folder, which Windows does not have. There it rests on `src/platform/held_dir.rs`:

- **A folder is held, not only opened.** A handle with `FILE_LIST_DIRECTORY` and no delete sharing keeps the folder from being renamed or deleted and its parents from being renamed (measured, `held_dir_tests.rs`), so its path goes on naming it and operations by path are safe. It shares writing, because Windows opens a folder for writing when a file is renamed into it, which is how git and most editors save. Write sharing leaves one thing open: an empty folder can be turned into a junction where it stands. So the deck holds `.dot-agent-deck` inside the project too, which keeps the project from being emptied.
- **A started process opens its folder itself, after `CreateProcessW` has returned.** The deck holds the folder until the process has one open and then compares the path again. After two seconds it reports the start and goes on holding in the background, for at most a minute. When it cannot go on holding, it ends the process and the start fails; when `.dot-agent-deck` is there and cannot be held, nothing is started.
- **A role starts in `C:\…`, while the protocol carries `\\?\C:\…`**, the canonical spelling. `cmd.exe` starts in no folder named the second way, nor in one on the network: it runs in `C:\Windows` instead. That is why a network folder is refused before anything is published.
- **Permissions are an access list.** `.dot-agent-deck` and the files in it are created with the user's access alone, in the call that creates them. In a folder that exists, other accounts lose what would let them change it and keep reading, as `chmod go-w` does on Unix; `keep_others_from_changing` in `src/platform/fsperm/windows.rs` does it. Administrators, `SYSTEM` and `TrustedInstaller` count as the user does, as root does on Unix.

`FolderIdentity` in `src/launch_records.rs` is the one answer to "is this the same folder": the volume, the file number and the time the folder was made.

## The user page, for a release that has Windows builds

**Not published, and not true of any release today.** This is the page written for users, kept for the pull request that turns publishing on. Until then it also says what a Windows build does and does not do.

DOT Deck (`dot-agent-deck`) runs on Windows in two ways: inside WSL, which is the fully supported way, and as a native Windows program, which is a **preview**. The preview is the terminal UI, the daemon and the CLI; there is no desktop app for Windows. Install it with `scoop install dot-agent-deck` ([Install with Scoop](#install-with-scoop)) and start it with `dot-agent-deck`.

**What "preview" means here:** the Windows builds are tested automatically, but nobody has used them on a real Windows desktop yet. Where this page says something is "not tried yet", it is built to work and has not been seen working. Please [report](https://github.com/vfarcic/dot-agent-deck/issues) what works and what does not.

### WSL or native Windows

| | Inside WSL | Native Windows (preview) |
|---|---|---|
| Support | The same as on Linux | Preview, with the gaps on this page |
| Install | The [Linux binary](../installation.md#download-binary), inside WSL | [Scoop](#install-with-scoop) or the [`.exe`](#install-the-exe) |
| Agents | The ones the deck supports on Linux | See [Which agents work on native Windows](#which-agents-work-on-native-windows) |
| Orchestrations, workflows and getting agents back after a restart | Yes | [Not yet](#what-native-windows-does-not-do-yet) |

Choose WSL unless your agents have to run as Windows programs. To use it, install [WSL](https://learn.microsoft.com/en-us/windows/wsl/install) and follow the Linux steps in [Installation](../installation.md) inside it.

### Install with Scoop

In PowerShell, with [Scoop](https://scoop.sh) installed:

```powershell
scoop bucket add vfarcic https://github.com/vfarcic/scoop-bucket
scoop install dot-agent-deck
```

It installs the x86_64 or the ARM64 build to match your machine. The ARM64 build is checked only for starting and reporting its version: the deck's tests have not run on ARM64. Pre-releases are a separate app, `dot-agent-deck-beta`.

Install without `--global` if you want the daemon to start when you log on: `dot-agent-deck daemon install` refuses a copy installed with `scoop install --global`, because other users of the computer can change files there ([Run the Daemon as a Service → Windows](#run-the-daemon-as-a-service)). To upgrade, see [Upgrade a Scoop install on Windows](#upgrade-a-scoop-install-on-windows).

### Install the .exe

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

### Which agents work on native Windows

None of these has been tried on a Windows desktop yet. "Should" means the deck is built to do it there.

| Agent | Starts | Shows its status on the card |
|---|---|---|
| Claude Code | Should | Should, with Claude Code 2.1.139 or newer |
| OpenCode | Should | Should |
| Pi | Should | [Should](#pi-on-native-windows) |
| Codex | Should | Should |
| Devin | Should | **No** |
| Antigravity | Should | Should |

An agent without status still has its card and its pane, and you can work with it there. The card does not tell you when the agent is working, waiting for you or finished.

- **Claude Code**: `claude --version` shows which one you have. If it is older than 2.1.139, update it and run `dot-agent-deck hooks install --agent claude-code` once.
- **Codex**: the deck runs it through `dot-agent-deck wrap`, as on macOS and Linux. Two things differ. When you run `dot-agent-deck wrap -- codex` yourself with some of its output redirected to a file, Codex's console takes all three streams and the redirected one does not stay apart. And the deck learns that Codex's screen is up only from its output going quiet, not from its terminal mode. A command that can start Codex in another home or folder, such as `set CODEX_HOME=D:\other&& codex`, `cd /d D:\other&& codex` or `codex.exe --cd D:\other`, gets its status from Codex's output as well as from its hooks, as on macOS and Linux. One limit applies to messages for Codex, such as a worker's report: after its pane changes size, the deck relies on the notice `⚠ 1 warning · f2 to view` in Codex's last row to know that it may wake Codex for one. It has not been checked yet whether Codex still shows the notice once it has finished a turn. If you dismissed that notice, or a later Codex version does not show it, the message can wait: send Codex a prompt and it takes its messages then, or restart it ([why](agent-messaging.md#native-windows-prd-2828)).
- **Devin**: the deck does not install Devin's hooks on Windows yet, so Devin's card shows no status. Devin runs hooks on Windows, but its docs do not say which shell runs them, and the deck has to know that to write a command the shell can run. `dot-agent-deck hooks install --agent devin` says so and writes nothing.
- **Antigravity**: the deck installs its hooks into `%USERPROFILE%\.gemini\config\hooks.json`, quoted for `cmd.exe`, which is how agy runs a hook on Windows. One thing works on macOS and Linux only: the card shows no final reply for a finished turn.
- **OpenCode** can stay on an empty screen when it starts. It installs a package for its plugins first, the deck's among them, and that can stop half way on Windows; it was seen with OpenCode 1.19.6 and any plugin, without the deck too. Close the agent, delete `node_modules` in OpenCode's config folder (`%USERPROFILE%\.config\opencode`) if it is there, run `npm install @opencode-ai/plugin@<version>` in that folder with the version `opencode --version` prints, and start the agent again.

#### An agent does not start

Give the deck the name you type in a terminal, such as `claude` or `opencode`; that works for an agent you installed with npm too. If the deck says that the command `was not found`, the agent is not in a folder on your `Path`, or its installer put only a script there that Windows cannot run. Install the agent, or give the deck the full path to its `.exe` or `.cmd`. After you change `Path`, restart the daemon from a new terminal with `dot-agent-deck daemon restart`.

#### Pi on native Windows

The deck reads Pi's status through an extension it puts in Pi's folder, `%USERPROFILE%\.pi\agent`, or the folder `PI_CODING_AGENT_DIR` names. There is nothing to set up. If you install Pi while the deck is running, restart the daemon with `dot-agent-deck daemon restart`.

#### Pasting text

Text you paste arrives as one paste, however many lines it has, and is not sent until you press Enter. A paste into one of the deck's own fields, such as the name in the New Agent form, becomes one line. When you reach a Windows machine over ssh, the deck cannot tell a paste of fewer than 20 characters from typing, so a line break in one counts as Enter. At the Windows machine itself that is so only for one short line, under 10 characters with the line break at its end: pasting it sends it.

### Teams of agents on native Windows

[Orchestrations](../orchestration.md), teams of agents started together, work as on macOS and Linux: start one from the New Agent form, with `dot-agent-deck dispatch --orchestration` or on a schedule.

- **Write role commands for `cmd.exe`.** `%NAME%` and double quotes work in a role's `command`; `$NAME`, single quotes and `exec` do not. A command that works on every system is the agent's name with its options, such as `claude --model sonnet`.
- **Keep the project in a folder of this computer, on a disk formatted with NTFS.** A team starts neither in a network folder or a drive connected to one, nor in `\\wsl.localhost`, nor on a FAT or exFAT disk such as many USB sticks, and the path may have at most 258 characters. The deck says which of these it is. For a project inside WSL, run the deck in WSL.
- **`the deck cannot keep other accounts from changing` the project's `.dot-agent-deck` folder** usually means that another account made it. Delete or rename that folder and start the team again.
- **`prepare the orchestration again`** means that the project folder or its configuration changed while the team was starting. Start the team again.

### Getting agents back on native Windows

When the deck restarts, after an upgrade or a crash for example, it brings your agents and teams back with their conversations, as on macOS and Linux. [Interrupted work](../interrupted-work.md) lists what did not come back and offers to restore it.

- **After "Shut down", agents may come back by themselves at your next sign-in.** With Fast Startup, which many PCs have turned on, Windows does not count shutting down as a restart. After **Restart** they are listed for you to restore instead. To leave them listed every time, run `dot-agent-deck config set daemon.restore_after_restart false`.
- **`where claude` lists a program of the deck first** when you run it in one of the deck's panes. The deck starts your agents through small programs of the same name, in `%LOCALAPPDATA%\dot-agent-deck\telemetry\bin`; each one starts the agent you installed.
- **`Won't come back after a restart: the deck's launcher could not be set up or was removed`** on a card means that those programs are missing, for example because an antivirus program took them away. The agent itself works. Allow that folder in your antivirus program, restart the deck, and start the agent again.
- **`an argument holds a line break`** means that an agent installed with npm was started with text of several lines on its command line, which Windows cannot pass on. Install Git for Windows with its `sh` on your `Path`, or leave the line break out.

### What native Windows does not do yet

- **The load average**: the **Host of this deck** overlay shows the disks and the memory, and **Load per core** reads `unknown`, because Windows has no load average.
- **Background commands** an agent leaves running are not counted, so its card does not read **Waiting** for them.
- **The desktop app.**

### Remote machines from native Windows

From native Windows you can work with a deck on a Linux or macOS machine. `dot-agent-deck connect` and `dot-agent-deck remote add`, `remote upgrade` and `remote doctor` use the `ssh` on your `Path`, such as the OpenSSH client that comes with Windows. Run them in a terminal on the Windows desktop: Windows' own `ssh.exe` does not return when it is started inside an ssh session, so `remote add` typed there hangs.

- **`dot-agent-deck remote test` reaches the deck through `dot-agent-deck daemon proxy-stdio` on the remote machine** rather than the ssh tunnel it uses between two Linux or macOS machines, so the remote deck needs a release that has that command. An older one is reported with `Run: dot-agent-deck remote upgrade <name>`. Whatever your ssh config says, the test's own ssh process forwards no ssh agent, X11 or Kerberos credentials, opens none of your configured port forwards, does not share an ssh connection and runs no `LocalCommand`. A `ProxyCommand` in your ssh config starts programs of its own, and those settings do not reach them. The test does not run through a jump host yet: before each command it runs on the machine, it asks ssh how that command would be routed, and when the deck's entry or your ssh config sends it through a jump host (a config can do that for some commands only), it stops before running that command and says so, because those settings would not reach the jump host's own ssh. Test such a deck from Linux or macOS. When the test fails at the transport, it asks the machine what it is (`uname -s -m`, then `echo %OS%:%PROCESSOR_ARCHITECTURE%:$PSEdition`), each command checked for a jump host first like the rest; when the machine's shell is not the one the entry's platform implies (an entry with no platform on a Windows machine, or a `windows` platform on a Linux or macOS machine), it records the platform it found and tries once more, as from Linux or macOS. An identity file given as a Windows path, such as `C:\Users\you\.ssh\id_ed25519` or `C:/Users/you/.ssh/id_ed25519`, is passed to ssh as it is; a relative one, or a drive-relative one such as `C:id_ed25519`, is refused. It is not tried yet.
- **`dot-agent-deck remote setup`** starts an agent that adds the machine for you; its last step is that same test.
- **`dot-agent-deck connect` exits with ssh's exit status**, as on Linux and macOS. A Windows status too large for one byte, such as `0xC000013A`, is passed on whole rather than cut down to a byte, so a script that checks it still sees a failure.
- **`dot-agent-deck remote doctor`** reads SKIP, with that reason, for its six checks about ssh port forwarding and the remote machine's `sshd -T` policy, and does not run those probes: from Windows the deck reaches the remote machine without ssh port forwarding. Its other checks run as from Linux or macOS, ForwardAgent's warning included, since `connect` forwards your ssh agent whenever your ssh config asks.
- **A native Windows machine can be the remote when its ssh shell is `cmd.exe`**, the Windows OpenSSH server's default. The tests stand in for `cmd.exe`; the parts below were tried against a real Windows ssh server on 2026-12-20.
  - **`remote add`** finds the machine is Windows when `uname` fails, and registers the deck already installed there: the first path `where dot-agent-deck.exe` prints, such as Scoop's shim. It records `platform` and that path under `windows_binary` in the deck list, then checks its version and installs its hooks with `cmd.exe` command lines (and `--service` runs `daemon install`). It does not install onto Windows: a machine with no deck is refused with "installing waits for Windows releases", and so is `remote upgrade` on a Windows deck. A machine whose ssh shell is PowerShell is refused with how to switch the `DefaultShell` value back to `cmd.exe`.
  - **`connect`** checks the deck with `"<binary>" --version` and `daemon hello`, then hands the terminal to `ssh -t` running `set "DOT_AGENT_DECK_VIA_DAEMON=1" && "<binary>"`. A Windows deck is not offered an upgrade, since `remote upgrade` cannot install one. A row that records no `windows_binary` runs `%USERPROFILE%\scoop\shims\dot-agent-deck.exe`.
  - **`remote test`** reaches it through `daemon proxy-stdio`, run through the recorded binary when there is one. A deck the list marks as Windows with no `windows_binary` gets the deck `where dot-agent-deck.exe` finds there, and when a daemon answers through it, the test records it as `windows_binary`, so `connect` runs that deck rather than Scoop's shim; a test that receives no daemon reply records no binary. When `where` finds no deck, or gives no answer the test can read, the test runs Scoop's shim, the deck `connect` runs for that entry, and records no binary. When `cmd.exe` cannot start the deck the test runs (the path does not exist, or the program is not there), the test fails, names that deck and says to install the deck on the machine with Scoop or to run `dot-agent-deck remote add` again so it records where the deck is; it does not report that the deck refused its attach endpoint, which is what the deck's own refusal reads as. Its TransportFailed line for a deck it reaches through `daemon proxy-stdio` says the daemon could not be reached through `dot-agent-deck daemon proxy-stdio` over ssh, since no ssh tunnel is opened there. When it finds a path `remote add` would refuse, the test fails with `remote add`'s message and does not run the deck. A platform or binary the test learned but could not record, because the deck list could not be read or written or the entry was changed or removed while the test ran, fails the test. A deck whose daemon attaches on a named pipe other than the default records it as `socket` (`\\.\pipe\…`), and the test points `daemon proxy-stdio` at it with `DOT_AGENT_DECK_ATTACH_SOCKET`; a `socket` that is not a named pipe, or holds a `"`, `%` or `!`, is refused before ssh runs. Run against a deck the list does not mark as Windows, from Linux or macOS or from Windows, it finds the machine is Windows when its first try fails at the transport and records that, together with the deck `where dot-agent-deck.exe` finds there as `windows_binary` when it finds one, so `connect` and the other commands run the deck the test reached. When the recorded platform no longer matches the machine, which happens when an older client moved the deck to another host and kept the old tag, its test fails at the transport, or the daemon does not answer through a tunnel to the socket the row recorded, and `remote test` probes the machine, records the platform it found (dropping the recorded `socket`, and `windows_binary` from a deck that is no longer Windows) and tries once more. Its success line points at `connect` and says the desktop app cannot reach a Windows deck yet ([#2829](https://github.com/vfarcic/dot-agent-deck/issues/2829)).
  - **`remote doctor`** checks HostReachable, RemoteBinary and ProtocolCompatible with `cmd.exe` command lines, and reads SKIP for the six checks about ssh port forwarding and the host's `sshd -T` policy, which a Windows deck does not use. ForwardAgent is still checked, and warns when your ssh config forwards your agent to that machine.
  - **Starting a daemon there from this machine is refused**, because a daemon started from a Windows ssh session ends with it; run `dot-agent-deck daemon install` on that machine so the daemon starts at logon.
  - **A `cmd.exe` line that runs the deck by its path is sent with nothing around it.** Windows' OpenSSH server runs `cmd.exe /c "<line>"`, and `cmd` removes that outer pair. The deck once added a pair of its own, and no deck command ran on a real Windows host (2026-12-20, OpenSSH 9.5 and 10.4). A recorded path may hold only letters, digits, spaces and `._+-\()`, so it needs no escaping inside its quotes.

### Run the daemon as a service

This is part of the native Windows **preview**; see [this page](#the-user-page-for-a-release-that-has-windows-builds) for what else works there. The service is a Task Scheduler task. It runs as you, without administrator rights, and starts when you log in. Its name is `dot-agent-deck-daemon-` and your account's ID, so it stays the same if your user name changes. Install prints the name, in something like:

```
registered task dot-agent-deck-daemon-S-1-5-21-1004336348-1177238915-682003330-1001 from C:\Users\you\AppData\Local\dot-agent-deck\daemon-task.xml (runs C:\Users\you\.local\bin\dot-agent-deck.exe daemon supervise at logon)
the daemon is running as task dot-agent-deck-daemon-S-1-5-21-1004336348-1177238915-682003330-1001
```

Use that name wherever this page says `<task name>`.

The XML file in that line is a copy of the task definition for you to read; Task Scheduler keeps its own. The daemon's output goes to `daemon.log` in `%LOCALAPPDATA%\dot-agent-deck`. Starting at logon has not been tested on a Windows machine yet; if the service misbehaves, check `schtasks /Query /TN <task name> /V /FO LIST` and that log, and please report it.

- **It starts at logon, not at boot**, and stops when you log off. An unattended machine needs automatic sign-in to come back after a reboot.
- **A crash or a kill starts it again** about two seconds later, and an upgrade restarts it on the new release, as on Linux. Either way the agents it ran end, and the new daemon [brings them back with their conversations](#getting-agents-back-on-native-windows). Battery power, idle time and running for days do not stop it.
- **`daemon stop` stops it until your next logon**, also with `--force`, or until you run `schtasks /Run /TN <task name>`.
- **Keep the deck on a local disk, where only you and administrators can change files**, such as a folder in your user profile or a Scoop install without `--global`. The task runs the deck as you at every logon, so `daemon install` refuses a copy someone else could replace: one another account on the computer can change, one on a network path or a mapped network drive, and one on a disk without file permissions, such as a FAT or exFAT USB drive.
- **A console window can appear for a moment** when the task starts at logon.
- **Variables from the installing shell** (the socket, state and file locations and the doorbell overrides listed above) are saved in the task. Credentials are not; see [Credentials and other environment](../daemon-service.md#credentials-and-other-environment).

**Windows:** set them as user environment variables (`setx ANTHROPIC_API_KEY sk-ant-...`, or Settings → System → About → Advanced system settings → Environment Variables). The task picks them up from its next start: your next logon, or after `dot-agent-deck daemon stop` and `schtasks /Run /TN <task name>`, with the name `daemon install` printed.

#### When `daemon install` refuses or fails

- **`daemon install` says no daemon answered in time.** Run `schtasks /Query /TN <task name> /V /FO LIST`, with the name `daemon install` printed, and read `daemon.log` in `%LOCALAPPDATA%\dot-agent-deck`. If the task runs, your shell and the task disagree about the daemon's location: run `daemon install` from a shell without `DOT_AGENT_DECK_SOCKET` or `DOT_AGENT_DECK_ATTACH_SOCKET` set, or with the values the task should use.
- **`daemon install` refuses a path containing `%`.** Task Scheduler would read it as an environment variable. Install the deck, or set the locations, under a path without `%`.
- **`daemon install` says someone besides you and this computer's administrators could replace the deck.** The message names the file or folder and who can change it, or says that it is on the network or on a disk that keeps no file permissions. Folders made directly under `C:\`, and a Scoop install with `--global` in its usual place under `C:\ProgramData`, let every user add files. Install the deck in your user profile, for example with `scoop install` without `--global`, and run `daemon install` from that copy.
- **`daemon install` or `daemon uninstall` says the task is already registered and belongs to, or can be changed by, another account.** Nothing was changed. Ask that account's user or an administrator to run the `schtasks /Delete` command in the message, then run yours again.

### Upgrade

`dot-agent-deck upgrade` and the TUI's dialog upgrade a downloaded `.exe` in place, even while the TUI and the daemon run from it. In a folder you cannot write, such as `C:\Program Files`, they show the `upgrade` command to run in PowerShell opened with **Run as administrator**.

#### Upgrade a Scoop install on Windows

The TUI's dialog and `dot-agent-deck upgrade` show these steps for a copy installed with Scoop. Stopping the daemon also stops its agents, so let them finish first ([Interrupted Work → Before you stop, restart or upgrade](../interrupted-work.md#before-you-stop-restart-or-upgrade)).

1. Quit the TUI, then run `dot-agent-deck daemon stop`.
2. Run `scoop update dot-agent-deck`. For a machine-wide install, run `scoop update --global dot-agent-deck` in a terminal opened with **Run as administrator**. The dialog and the command show the form that fits your copy, also when Scoop is set up to install somewhere else. If Scoop says the latest version is already installed, run `scoop update` to refresh its buckets, then try again.
3. Start the TUI again with `dot-agent-deck`.

#### Move from the beta Scoop manifest to the stable one

The beta manifest only ever gets pre-releases, so `scoop update dot-agent-deck-beta` cannot reach a stable release. With the TUI and the daemon stopped, the switch is:

```powershell
scoop uninstall dot-agent-deck-beta
scoop install dot-agent-deck
```

#### The old `.exe` after an upgrade on Windows

After a downloaded `.exe` is replaced, the previous version can stay beside it as `dot-agent-deck.old-<id>.exe` while a daemon still runs from it. The deck deletes it at a later start or upgrade. If an upgrade was cut off, for example by a power loss, and `dot-agent-deck.exe` is missing, rename that file back to `dot-agent-deck.exe`.

### What behaves differently on native Windows

- **Commands run in `cmd.exe`.** When an agent's command has more than one word, `cmd.exe` on the daemon's machine runs it (or the shell `%COMSPEC%` names), not PowerShell. PowerShell aliases, functions and `$env:` variables do not work in it. Put a path or an argument that contains spaces in double quotes. A double quote inside a variable expression, such as `%NAME:"=%`, does not work. A command must be one line: the deck refuses a longer one, because `cmd.exe` would run only the first line. Put `&&` between the commands, or put them in a `.cmd` file.
- **A program in the project folder needs its path.** `cmd.exe` normally runs a program from the current folder before one on your `Path`; for an agent's command, and for what the agent then runs through `cmd.exe`, the deck turns that off, and so does `dot-agent-deck wrap` when you run it yourself, so that a program in a downloaded project does not run in place of your agent. Write `.\build.cmd`, not `build.cmd`.
- **Stopping an agent is abrupt.** The deck asks the agent to stop first, but the request often cannot reach it on Windows, so after about three seconds the deck ends it and what it started. Let an agent finish saving before you close it.
- **What an agent leaves running ends with the daemon.** A development server an agent started and left in the background ends when you close that agent, and also when the daemon stops, restarts or crashes. Start a server you want to keep in a terminal outside the deck.
- **Restart the deck from outside it.** A TUI you start in a shell pane of the deck, and a daemon started in a pane, end with that pane. So when a TUI in a pane finds a daemon of another version, it does not restart it: it says `Nothing was stopped` and asks you to run it from a terminal outside the deck.
- **A process can outlive its agent.** A process the agent starts in its very first moments can keep running after you close the agent. End it in Task Manager.
- **`TERM` is `xterm-256color` in a pane**, as in a Unix terminal, unless you set `TERM` yourself. Windows sets none, and some agents then draw a simpler screen that the deck cannot read.
- **Copying.** Text you select in the TUI goes to the Windows clipboard. Over `dot-agent-deck connect` it reaches your clipboard only through the terminal, so use Windows Terminal; the older console window may ignore it.

### Who else can reach your deck

The deck belongs to your Windows account, not to one sign-in: if you are signed in twice, for example at the desk and over Remote Desktop, both sessions use the same daemon and see the same agents.

A deck you start as administrator is the exception: only programs that also run as administrator can connect to it, because its agents run with those rights. A TUI in an ordinary terminal then says `Windows refused access to the deck`. Start the TUI from an administrator terminal too, or stop the deck there with `dot-agent-deck daemon stop` and start it again from an ordinary one, which is the better choice unless an agent needs administrator rights. A deck started over ssh by an administrator runs as administrator.

The other way round is allowed: a TUI or a command you run as administrator can use the deck you started without those rights. It trusts whatever program of yours answers as the deck, and while no deck runs, any program you run could take that place. Such a program would see what you type into the administrator TUI and what its commands send, and decide what they show. `dot-agent-deck daemon stop --force` ends a process only when it is yours and is a `dot-agent-deck` program; otherwise it names what it found and ends nothing. To avoid the question, start the deck and everything that connects to it with the same rights.

Another ordinary user of the computer cannot connect to your daemon, so they cannot read or control your agents through it, and your deck refuses to talk to a daemon another user runs in its place. Such a user can stop your deck from starting, by taking its names first. The daemon then reports that the named pipe `already exists — another daemon (or another user) holds it`: check for a daemon of your own with `dot-agent-deck daemon status`, and if there is none, ask the other user or an administrator.

This protects the connection, not your files. Keep `dot-agent-deck.exe`, the deck's configuration and any folder you set with `DOT_AGENT_DECK_STATE_DIR` where only you and administrators can change files, such as your user profile. `dot-agent-deck daemon install` refuses a program that someone else could replace, and so does `dot-agent-deck hooks install`: it skips such a copy for one only you can change, and fails, naming the file or folder and who can change it, when there is none. For Codex and Antigravity, whose hooks run in `cmd.exe`, it also refuses a deck whose path holds `%` or `!`, which `cmd.exe` would expand into another path, and leaves the agent's hook file as it was; install the deck in a folder without those characters.
