# Native Windows

The command-line deck (the TUI, the daemon and the CLI) builds, runs and is tested on Windows, and releases cut since publishing was turned on carry it as a **preview**: `dot-agent-deck-windows-amd64.exe`, `dot-agent-deck-windows-arm64.exe` and a Scoop manifest that installs them. v0.52.4 and earlier have none of these. What users are told is on [Windows](../windows.md). The maintainer decided on 2026-12-16, for PRD [#164](https://github.com/vfarcic/dot-agent-deck/issues/164), to keep the code unpublished until a pull request of its own turned publishing on; this page records [what is still open](#what-is-open).

## What publishing is made of

`WINDOWS_BUILDS_PUBLISHED` in `src/self_upgrade/detect.rs` is the program's switch. While it is `true`, a copy on Windows is upgraded the way it was installed; `false` makes the upgrade dialog and `dot-agent-deck upgrade` say that no Windows builds are published. These change together, so taking publishing back is one change to all of them:

- `.github/workflows/release.yml`, job `build`: the two Windows legs, the Windows build step before **Package**, and `shell: bash` on **Package**. The plain **Build** step and the Rust cache leave Windows out. A failed Windows leg stops the Linux and macOS release too.
- `.github/workflows/release-publish.yml`, job `publish`: the two Scoop steps after the Homebrew ones.
- The `SCOOP_BUCKET_TOKEN` secret, declared under `workflow_call` in `release-publish.yml` and passed by `release.yml`'s `publish` job. A called workflow gets no secret it is not handed, and without this one the Scoop step fails after the release and the formula are out.
- `scripts/release-publish-gate.sh`: the two `.exe` files in `CLI_ASSETS`, so a draft without them is not published.
- `.github/workflows/ci.yml`: `build-windows-release` on pushes to `main`.

`windows_builds_are_published_everywhere_or_nowhere` in `xtask/linkage-check/src/release_workflow_wiring.rs` fails when the switch, the legs, the Scoop steps, their secret and the CI job do not agree, and `release_gate_008` when the gate and the release's matrix do not. The user docs follow the switch by hand.

**The Scoop manifest in the bucket.** Releases up to v0.52.3 updated `vfarcic/scoop-bucket`, each time naming a Windows file that release did not have, so `scoop install dot-agent-deck` failed. PR [#2857](https://github.com/vfarcic/dot-agent-deck/pull/2857) stopped that, and both manifests were removed from the bucket on 2026-12-17. The first stable release with Windows builds creates `dot-agent-deck` again, and the first pre-release `dot-agent-deck-beta`.

**Make the first release with Windows builds a stable one.** Publishing any release, a pre-release included, also puts the docs of `main` on the site, and so does `/publish-docs`. Until a stable release has Windows builds, the [Windows page](../windows.md) would tell users to run `scoop install dot-agent-deck` and to download the `.exe` from the latest release, and both would fail.

## Try a Windows build

- **Build it** on Windows: `cargo build --release`, then `target\release\dot-agent-deck.exe`. A clone needs its symlinks first ([Windows symlinks](windows-symlinks.md)).
- **Or take one from CI**, without a Rust toolchain: `gh workflow run ci.yml --ref <branch> -f linux_jobs=false -f build_macos=false`, then `gh run download <run-id> -n dot-agent-deck-x86_64-pc-windows-msvc-attempt-1` (or `aarch64`). It is kept for 7 days and reports the version `0.0.0-windows-release-check.<run-id>` ([Where `build-windows-release` runs](ci-on-demand.md#where-build-windows-release-runs)).

## What works

Since PRD [#2828](https://github.com/vfarcic/dot-agent-deck/issues/2828) a Windows daemon advertises the same capabilities as a Linux or macOS one: `DAEMON_CAPABILITIES` in `src/daemon_protocol.rs` is one list. A Windows daemon from before that PRD withholds some of them, so a client still has to read the list. [The user page](../windows.md) says what a user gets and which limits there are; these are the limits that need code:

| Not there on Windows | Where | What the user sees |
|---|---|---|
| The desktop app | Reaching a Windows deck from it is [#2829](https://github.com/vfarcic/dot-agent-deck/issues/2829) | `remote test` says so |
| Devin's hooks | `src/devin_hooks_manage.rs`: Devin's docs name no shell for hooks on Windows | A card without status, and a message from `hooks install` |
| Background commands | `platform::proc::process_table` answers `None` | No **Waiting** for background work |
| The check of an input box that something was typed into | `src/composer_probe/`, Linux only | As on macOS, the deck holds its notice until the next prompt |
| The load average | Windows has none | `unknown` |

## How it is built

How [messages reach an agent](agent-messaging.md#native-windows-prd-2828) and how [agents come back after a restart](agent-restore.md#windows) are on the pages of those subjects. The rest is here.

### Remote machines

`connect`, `remote add`, `remote upgrade`, `remote test` and `remote doctor` run the `ssh` of the machine they are typed on (`src/remote.rs`, `src/connect.rs`, `src/remote_test.rs`, `src/remote_tunnel.rs`).

- **`remote test` uses no tunnel when either end is Windows**, because a Windows end has no Unix socket to forward. It runs `dot-agent-deck daemon proxy-stdio` on the remote machine over ssh, and the attach protocol goes through that process's input and output (`src/daemon_proxy_stdio.rs`). Its ssh process forwards no agent, X11 or Kerberos credentials, opens no configured port forward, shares no connection and runs no `LocalCommand`. A `ProxyCommand` starts programs of its own, which those settings do not reach. Nor do they reach a jump host's ssh, so before each command the test asks ssh how that command would be routed and stops when a jump host is on the way.
- **`remote doctor` skips six checks** about port forwarding and the host's `sshd -T` policy when either end is Windows, and still checks ForwardAgent, because `connect` forwards the agent whenever the ssh config asks.
- **Finding out that a host is Windows.** `remote add` asks `uname`, and when that fails `echo %OS%:%PROCESSOR_ARCHITECTURE%:$PSEdition`, which tells `cmd.exe` from PowerShell. It records `platform` (`windows-amd64` or `windows-arm64`) and the first path `where dot-agent-deck.exe` prints as `windows_binary`. Commands for a row without a `windows_binary` run `%USERPROFILE%\scoop\shims\dot-agent-deck.exe`.
- **`remote test` corrects a row.** When it fails at the transport, it probes the machine, records the platform it found and tries once more. It drops the recorded `socket`, and `windows_binary` from a row that is no longer Windows. It records a `windows_binary` it had to look for only once a daemon has answered through it. A change it could not write to the deck list fails the test.
- **A daemon on another pipe** is recorded as the row's `socket` (`\\.\pipe\…`) and handed to `proxy-stdio` as `DOT_AGENT_DECK_ATTACH_SOCKET`. A value that is not a named pipe, or that holds a `"`, `%` or `!`, is refused before ssh runs.
- **A `cmd.exe` line is sent with nothing around it.** Windows' OpenSSH server runs `cmd.exe /c "<line>"`, and `cmd` removes that outer pair. The deck once added a pair of its own, and no deck command ran on a real Windows host (2026-12-20, OpenSSH 9.5 and 10.4). A recorded path may hold only letters, digits, spaces and `._+-\()`, so it needs no escaping inside its quotes.
- **A daemon is not started over ssh** on a Windows host, because it ends with the ssh session (measured 2026-12-20, 2 of 2). `daemon install` is the way.
- **Windows' own `ssh.exe`, started inside an ssh session, does not return** once the remote command has ended. No time limit of the deck's covers it, because the connection was made.

### The folder a team starts in

Preparing a team publishes its instructions into the project, and each role starts only in the folder that was prepared. `src/project_resolve.rs` and `src/orchestrator_context.rs` hold that on Unix with operations relative to an open folder, which Windows does not have. There it rests on `src/platform/held_dir.rs`:

- **A folder is held, not only opened.** A handle with `FILE_LIST_DIRECTORY` and no delete sharing keeps the folder from being renamed or deleted and its parents from being renamed (measured, `held_dir_tests.rs`), so its path goes on naming it and operations by path are safe. It shares writing, because Windows opens a folder for writing when a file is renamed into it, which is how git and most editors save. Write sharing leaves one thing open: an empty folder can be turned into a junction where it stands. So the deck holds `.dot-agent-deck` inside the project too, which keeps the project from being emptied.
- **A started process opens its folder itself, after `CreateProcessW` has returned.** The deck holds the folder until the process has one open and then compares the path again. After two seconds it reports the start and goes on holding in the background, for at most a minute. When it cannot go on holding, it ends the process and the start fails; when `.dot-agent-deck` is there and cannot be held, nothing is started.
- **A role starts in `C:\…`, while the protocol carries `\\?\C:\…`**, the canonical spelling. `cmd.exe` starts in no folder named the second way, nor in one on the network: it runs in `C:\Windows` instead. That is why a network folder is refused before anything is published.
- **Permissions are an access list.** `.dot-agent-deck` and the files in it are created with the user's access alone, in the call that creates them. In a folder that exists, other accounts lose what would let them change it and keep reading, as `chmod go-w` does on Unix; `keep_others_from_changing` in `src/platform/fsperm/windows.rs` does it. Administrators, `SYSTEM` and `TrustedInstaller` count as the user does, as root does on Unix.

`FolderIdentity` in `src/launch_records.rs` is the one answer to "is this the same folder": the volume, the file number and the time the folder was made.

### The console window at logon

When the logon task starts the daemon, a console window shows for about 0.2 seconds (seen on a Windows Server 2025 desktop, 2026-12-20): Windows gives a console program a window before its first line runs, and `src/daemon_supervise.rs` lets go of it as soon as it can. **It stays that way**, because each way around it found so far costs more than the flash:

- **The `consoleAllocationPolicy` manifest entry** set to `detached` ([Microsoft's page](https://learn.microsoft.com/windows/console/console-allocation-policy)) is the cleanest one. It needs Windows 11 24H2 and older versions ignore it, and a deck started from Explorer or the Start menu would get no console either, so the TUI would have to allocate its own. Whoever takes it up has to try on a real machine: the logon task, a start from Explorer and the Start menu, a start from `cmd.exe`, PowerShell and Windows Terminal, and `wrap` in a pane.
- **`conhost.exe --headless`** is undocumented, and the supervisor letting go of its console could end it.
- **A second `.exe` without a console** is one more file for the release, the Scoop manifest and the self-upgrade to carry.
- **Running the task whether or not the user is logged on** puts the daemon in another session, without the user's desktop and saved credentials.
- **A script that starts the deck hidden** needs `wscript`, which Microsoft is retiring, or PowerShell, which shows a window itself.

The task's `<Hidden>` setting hides the task in Task Scheduler's list, not its window.

## What is proven, and where

### In Windows CI

`build-windows` runs the fast tier on Windows on pull requests, except Renovate's that change only a devbox or a flake lock. It uses no real agent: stand-ins play them, mostly the test binary run again. Most of what Windows alone can get wrong is tested in these files, the rest beside the code, for example in `src/platform/`:

| Subject | Tests |
|---|---|
| The daemon, Ctrl-C in a pane, processes that end with the daemon | `tests/windows_daemon.rs` |
| Which program a command starts, npm's `.cmd` files, `TERM` | `tests/windows_agent_command.rs`, `windows_agent_start.rs`, `windows_pane_term.rs` |
| Codex under `wrap` | `tests/windows_wrap.rs`, `src/wrap/windows.rs` |
| Hooks of Claude Code, Antigravity and Devin | `tests/windows_hook_command.rs`, `windows_antigravity_devin_hooks.rs` |
| Messages: receivers, the typed notice, a Reply from the card | `tests/windows_receivers.rs`, `windows_doorbell.rs` |
| Teams | `tests/windows_teams.rs`, `windows_team_runs.rs`, and `windows_doorbell_011` for delegating and reporting back |
| Agents and teams after a restart | `tests/windows_restore.rs`, `windows_launch_shim.rs`, `windows_shim_arguments.rs` |
| Disks and memory of the host | `tests/windows_host_metrics.rs` |

**All of it passed on 2026-12-21** ([run 50765073036](https://github.com/vfarcic/dot-agent-deck/actions/runs/50765073036), on `2fa676f6d`): the Windows job ran 7,685 tests with 0 failures. The jobs for the other platforms passed in the same run, and so did both of `build-windows-release`.

A Windows machine as the remote is played by a stand-in for `ssh` and `cmd.exe` in `tests/e2e_remote_windows_host.rs`, which lane 1 runs on Linux. `build-windows-release` is the one CI job that builds ARM64 and links the C runtime in; it runs on pushes to `main` and on manual dispatch.

### On a Windows machine

An agent went through both [checklists](#what-is-open) on a Windows Server 2025 desktop on 2026-12-19 and 2026-12-20, the second time with the build of `999eaa2a9`. Left out were the items that need a published release, Antigravity or Devin. Windows 11 was not used, and no agent was signed in.

- **Passed:** start, resize, copying, closing the terminal, closing agents with what they had started, upgrade's refusal, files only their owner can read, a second user shut out, `daemon install` with its refusals and a start at logon, and Ctrl-C under the logon task.
- **Remote machines passed in both directions**, against Windows' own OpenSSH 9.5 and a Linux machine: `remote add`, `remote test`, `remote doctor`, `connect` and lost connections, after the defects of the first run were fixed.
- **Claude Code, Codex, OpenCode and Pi ran with a stand-in for the model service**: they start, take keys and show their status. That is not the same as a real sign-in.
- **What the deck knows of Claude Code's and Codex's screens in a Windows pane** comes from recordings made there ([Native Windows](agent-messaging.md#native-windows-prd-2828)).

**Newer than that build, so on Windows seen in CI alone, with stand-ins:**

- **Message delivery**: the receivers, the typed notice and typed presses, and when an agent counts as ready again after its pane changed size. That includes waiting while an agent redraws, and reading a redraw that Windows passes on in two writes.
- **Teams**: preparing and starting one, one dispatched into a worktree, and workers started on demand.
- **Getting agents and teams back**: the named job that proves an old agent gone, the start of the computer, saved tasks, and leaving an agent for the person to restore when others can change its folder or when only the deck runs as administrator.
- **How an agent is started**: the deck's launcher under the agent's name, arguments handed on whole or refused with a reason, npm's Codex launcher under `wrap`, and the daemon's `PATH` in every pane.
- **A deck that runs as administrator**, which ordinary programs cannot connect to, and `daemon stop --force`, which ends only a `dot-agent-deck` program of the same user.
- **Figures and folders**: the host's disks and memory, token counts for telemetry, and Codex's and Pi's folders found without `CODEX_HOME` and `PI_CODING_AGENT_DIR`.
- **The fixes for what that session found**: pasting several lines, emoji and AltGr, the version question at start, the terminal after a killed `ssh`, the window the logon task left open with Scoop, Ctrl-Break in the TUI and `connect`, and plugin errors drawn over an agent.
- **Smaller ones**: pasting into the deck's own fields, no Ctrl-Break when an agent is closed, the dialog for a daemon that does not answer a stop, leftover temporary files of the hook setup, and the notice about OpenCode 2's shared service. How OpenCode 2 runs on Windows was read from its source, not seen.

## What is open

Not checked yet, so a release publishes the preview without it:

**On a Windows machine, with the stand-in for the model service.** This last pass has not run: the login needed to start the test machine has to be renewed first.

- **The list above, newer than `999eaa2a9`**, with the real Claude Code, Codex, OpenCode and Pi. Repeat the fixes for that session's findings in Windows Terminal and in the old console, compare the host's figures with Task Manager, and start a team on a mapped drive and on a FAT disk, which the deck has to refuse.
- **Messages after a size change**, to an idle and to a busy agent. For Codex, whether it still shows the notice the deck relies on once a turn has finished ([Native Windows](agent-messaging.md#native-windows-prd-2828)).
- **Agents that come back** after `daemon stop`, a killed daemon, a sign-out, a restart and a hard stop: each of the four agents with its conversation, once. Also that `claude doctor`, `claude update` and Codex's own update find the agent's files rather than the deck's program of the same name, and that the antivirus leaves `%LOCALAPPDATA%\dot-agent-deck\telemetry\bin` alone.
- **A deck that runs as administrator**: that an ordinary program cannot end its agents, and that hooks reach it through Git Bash.
- **Telemetry that came with the deck's launcher**: tokens of agents that an agent started, Codex's own telemetry, and the launch mark (`src/launch_mark.rs`).

**With a signed-in agent:**

- **A real sign-in with each agent**, once. The stand-in shows neither the sign-in pages nor real models, nor Claude Code's auto mode, which asks the real service.
- **Antigravity and Devin**: Antigravity's hooks in the real `agy`, whether it gets its messages after a size change (its redraw in a Windows pane was not measured), and the shell Devin runs its hooks with.

**By a person on Windows 11:**

- **Fast Startup**, on a PC, since a cloud machine does not have it: which agents come back after "Shut down".
- **The VM checklist**, repeated by a person on Windows 11. It is in the body of PR [#2908](https://github.com/vfarcic/dot-agent-deck/pull/2908), which brought remote machines, Codex and Antigravity to Windows. Four of its items read differently now: closing the terminal leaves Codex running, as the desktop checklist says and item 10 does not; item 15 records `windows-amd64`, not `windows`; item 26 reads six SKIP, not seven; and in item 40 `remote add` gives up after the 10 seconds ssh may take to connect, while the overall time limit is `connect`'s and `remote doctor`'s.
- **The desktop checklist**, repeated by a person on Windows 11. It is in the body of PR [#2857](https://github.com/vfarcic/dot-agent-deck/pull/2857), under "For a person with a Windows desktop". Its items marked (later) need a published release. Do them on the first stable release with Windows builds, or on a pre-release after it, not on a pre-release before it ([why](#what-publishing-is-made-of)). Claude Code's card can stay on Thinking after `Esc`, which is no Windows defect: it does so on Linux too ([#2944](https://github.com/vfarcic/dot-agent-deck/issues/2944)).
