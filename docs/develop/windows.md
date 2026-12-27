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
- **Or take one from CI**, without a Rust toolchain: `gh workflow run ci.yml --ref <branch> -f linux_jobs=false -f build_macos=false`, then `gh run download <run-id> -n dot-agent-deck-x86_64-pc-windows-msvc-attempt-<n>` (or `aarch64`), where `<n>` is the run attempt that built it: 1, or higher if the job was rerun. It is kept for 7 days and reports the version `0.0.0-windows-release-check.<run-id>` ([Where `build-windows-release` runs](ci-on-demand.md#where-build-windows-release-runs)).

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
- **A role starts in `C:\…`, while the protocol carries `\\?\C:\…`**, the canonical spelling. `cmd.exe` starts in no folder named the second way, nor in one on the network: it runs in `C:\Windows` instead. That is why a network folder is refused before anything is published. A mapped drive is refused with it, since its canonical path is the share's.
- **Every way to start a team asks the same question first**, `unsuitable_for_team` in `src/orchestrator_context.rs`: a folder on the network, a path over 258 characters, or a disk that keeps no file permissions, where nothing could keep other accounts from changing the team's instructions. `prepare_orchestrator_context` asks it for the TUI, a schedule and `dispatch`, and the desktop's prepared start asks it before its question about the project's commands, as the TUI does. A saved workspace asks it when the TUI opens and keeps the team's entry, and a person's restore of an agent of a team asks it too. A single agent is not asked: it starts in such a folder, and on a FAT disk a person can restore it.
- **A single agent in a folder named by a share (`\\server\share`) is started without `cmd.exe`** (`start_command_on_the_network` in `src/agent_pty.rs`). That works for one program with its arguments, npm's launchers included, which are started through their target. What only `cmd.exe` can run is refused before anything starts; the wrapper and the launch shim refuse a batch file only they get to see. `pushd`, which gives the share a drive letter for the time being, is not used: the agent would then be in another path than its card and its trust name. A folder on a drive connected to a share (`Z:\proj`) is started through `cmd.exe` as any other, as long as it is still named by that letter. Its canonical path is the share's, so what resolves a folder an agent is to start in puts the letter back (`under_its_drive_letter` in `src/platform/paths.rs`): the folder listing the desktop app and the TUI choose from, and `dispatch --dir`. A folder a link on that drive leads to elsewhere keeps the share's name. An agent started under a drive letter and one started by the share's path are in one folder, so what guards a folder compares canonical paths too: the hold of a `dispatch --dir`, and the hold a worktree's removal takes (`spellings` in `src/agent_pty.rs`). OpenCode started under a drive letter reports the share's path, so its row in the desktop app shows that path and the dashboard filter matches it, not the letter; its restore, its session and its Git facts do not depend on the spelling: a restore uses the folder the deck recorded at the start, and a session is matched by its pane and agent.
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
| Messages: receivers, the typed notice, a message to a dispatcher | `tests/windows_receivers.rs`, `windows_doorbell.rs` |
| Teams | `tests/windows_teams.rs`, `windows_team_runs.rs`, and `windows_doorbell_011` for delegating and reporting back |
| Agents and teams after a restart | `tests/windows_restore.rs`, `windows_launch_shim.rs`, `windows_shim_arguments.rs` |
| Commands the deck prints to be pasted into `cmd.exe` or PowerShell | `tests/windows_pasted_commands.rs` |
| Disks and memory of the host | `tests/windows_host_metrics.rs` |

**All of it passed on 2026-12-21** ([run 50765073036](https://github.com/vfarcic/dot-agent-deck/actions/runs/50765073036), on `2fa676f6d`): the Windows job ran 7,685 tests with 0 failures. The jobs for the other platforms passed in the same run, and so did both of `build-windows-release`.

A Windows machine as the remote is played by a stand-in for `ssh` and `cmd.exe` in `tests/e2e_remote_windows_host.rs`, which lane 1 runs on Linux. `build-windows-release` is the one CI job that builds ARM64 and links the C runtime in; it runs on pushes to `main` and on manual dispatch.

### On a Windows machine

An agent went through both [checklists](#what-is-open) on a Windows Server 2025 desktop on 2026-12-19 and 2026-12-20, the second time with the build of `999eaa2a9`. Left out were the items that need a published release, Antigravity or Devin. Windows 11 was not used, and no agent was signed in.

- **Passed:** start, resize, copying, closing the terminal, closing agents with what they had started, upgrade's refusal, files only their owner can read, a second user shut out, `daemon install` with its refusals and a start at logon, and Ctrl-C under the logon task.
- **Remote machines passed in both directions**, against Windows' own OpenSSH 9.5 and a Linux machine: `remote add`, `remote test`, `remote doctor`, `connect` and lost connections, after the defects of the first run were fixed.
- **Claude Code, Codex, OpenCode and Pi ran with a stand-in for the model service**: they start, take keys and show their status. That is not the same as a real sign-in.
- **What the deck knows of Claude Code's and Codex's screens in a Windows pane** comes from recordings made there ([Native Windows](agent-messaging.md#native-windows-prd-2828)).

**A second pass, on 2026-12-23, with the build of `c441bf445`** (CI run 51373198452), again on Windows Server 2025. Real Claude Code (2.1.353 and 2.1.357), Codex (0.179.0 and 0.180.0), OpenCode 1.19.6 and Pi 1.10.0 ran with a stand-in for the model service; none was signed in. "All four" means those agents. What passed:

- **Messages** to all four: while idle, while busy, with a half-typed line in the box, and after the pane changed size. The exception was Codex drawing the typed notice late, below. Nothing was typed after the program in the pane had ended (Claude Code, Codex).
- **Getting agents back**, all four: by themselves after `daemon stop`, a killed daemon and a sign-out, and listed and then restored by hand after a restart of the computer and a power cut. A daemon killed while one of Claude Code's tools ran left nothing behind. An agent in a folder other users can change was left to the person (Claude Code, Pi). The exceptions are below.
- **Updates**: a new deck under four running agents, and `claude update` and `codex update` under a running agent. Defender was on, with no exclusion.
- **A deck that runs as administrator**, also over ssh (Claude Code).
- **Teams**: one in a worktree with delegating and reporting back (all four), workers started on demand (Claude Code, Pi), and a scheduled one, of which only the lead was tried. Single agents ran on a FAT disk and on a mapped drive.
- **Starting agents** from Git Bash and PowerShell 7 (Claude Code, Codex, Pi), a line too long for a batch file refused with the reason (a test program), and the daemon's `PATH` in a pane.
- **Pasting** into a pane in Windows Terminal, also over ssh, where under 20 characters with a line break arrive as Enter; into the New Agent form's Name in both consoles, and into the filter in Windows Terminal.
- **The fixes for the first session's findings**: the version question at start and the terminal after a killed `ssh.exe`, in both consoles; Ctrl-Break in the TUI, in both consoles; no window left open by the logon task, on a hand-made copy of Scoop's layout; and no plugin errors over OpenCode or Pi.
- **Remote machines**: `remote add`, `remote test` and `connect` to Linux.
- **Figures**: the host's memory, disks and processor count, compared with Windows' own counters, and token counts of all four without `CODEX_HOME` and `PI_CODING_AGENT_DIR`. Claude Code's tokens count only when it ends with `/exit`.

**What that pass found, fixed since.** None of these fixes has been tried on a Windows machine:

- **Codex drew the typed notice later than the deck waited**, so a message stayed undelivered, and a Codex restored just before could lose its conversation at the next restart ([A late echo](doorbell-admission.md#a-late-echo)).
- **Codex kept the start of the notice in its box** after a time with no CPU left, and got no more messages (found on `fc421e033`). What a ring left is now removed once Codex draws again ([What a ring that gave up left](doorbell-admission.md#what-a-ring-that-gave-up-left)).
- **A deck window whose starter had exited was refused as an agent's**, and showed no agents, while another program still held the starter open, as PowerShell's `Start-Process -PassThru` does (found on `fc421e033`). The walk up a caller's processes now goes on to an exited parent that is held open, so that it is still compared with the panes, and ends there: what it left behind is a person's unless it was a pane's own process (`parent_even_ended_of` and `ended_and_held` in `src/platform/proc/windows.rs`, `walk` in `src/request_origin.rs`). A caller that has itself exited is neither.
- **An agent started in a network folder ran in `C:\Windows`**, while its card named the folder (found on `fc421e033`). It now runs in that folder, or is refused.
- **Opening the TUI started a saved team on a FAT disk or a mapped drive**, which a new team is refused (found on `fc421e033`).
- **An agent whose program was missing or blocked at a restart** could only be started over once the program was back. It can now be restored in its conversation ([Agent restore](agent-restore.md)).
- **A team on a FAT disk started from the TUI without its lead ever getting its role, and one on a mapped drive started at all.** Both are refused before anything starts, in the TUI, the desktop app, a schedule and `dispatch`.
- **Pasting in the old console.** Line breaks of a text that has only line feeds vanished, because the console types Ctrl+Enter for each. Over ssh into a Windows deck the paste marks showed as `[200~` and `[201~`, and a line break in a short paste could submit: the console hands the marks to `ssh` as characters without a key, and the escape character in front of each was dropped (`vendor/crossterm/VENDORED.md`, `src/terminal_input.rs`). When such a paste stops for more than 5 seconds before its end mark, or its end mark is not there after 30 seconds, what has come goes to the agent as a paste. For the next minute, or until the end mark comes, three keys that arrive together are then a paste, as at a local keyboard, one short line and its Enter or line breaks alone included, and the keys right before an end mark are one whatever they are. "Together" means at most 5 ms between two keys (`KEY_GAP`). What is left, each time only for keys not right before the end mark: a line break of the rest submits when it arrives alone or with one other key, or when the keys of the rest arrive more than 5 ms apart, which is typing; and once the minute (`REST_MAX`) has passed without an end mark, it takes 20 keys to make a paste again, as always over ssh. The pauses are counted while the thread that reads the console waits for it (`WaitClock`), not by the time of day: on a loaded machine that thread can run late with the next keys already there, which split a large paste and typed its rest. One case is left: a mouse movement between two keys of a paste, read late, uses the whole wait up, so what came before it can be taken as typed, and a line break in it submits. That needs a loaded machine and fewer keys before the movement than make a paste. A pause of the console itself in the middle of a paste still splits it; for a second after a paste the deck therefore waits 50 ms for more before it takes keys as typed (`AFTER_PASTE`). That joins what comes within the 50 ms; it does not make the rest of an unmarked paste a paste. The rest follows the ordinary rule for keys, so where it is one or two keys, or one line of fewer than 10 keys with its Enter (20 over ssh), its line break still submits.
- **Ctrl-Break in `connect` in the old console** left the remote picture on the screen, because Windows' `ssh.exe` then ends with exit code 0. The terminal is now put back however the session ends.
- **`daemon stop` of a deck that runs as administrator**, by an ordinary program, said only `Access is denied. (os error 5)`.
- **Messages**: `schedule run-now` reported a run that started nothing as run; the text for an agent left alone on a FAT disk advised a Security tab that FAT does not have; the refusal of a network folder did not say it is one; paths were shown as `\\?\C:\…` or with doubled backslashes; and the refusal to start an agent beside its restored one named no time.

**On Windows seen in CI alone, with stand-ins:** no Ctrl-Break when an agent is closed, the dialog for a daemon that does not answer a stop, leftover temporary files of the hook setup, the notice about OpenCode 2's shared service (how OpenCode 2 runs on Windows was read from its source, not seen), `daemon stop --force` ending only a `dot-agent-deck` program of the same user, saved tasks after a restart, arguments of npm's Codex launcher handed on under `wrap`, and a team coming back with its workers (on the machine only the lead of an on-demand team was seen coming back).

## What is open

Not checked yet, so a release publishes the preview without it:

**On a Windows machine, with the stand-in for the model service:**

- **The fixes since `c441bf445`**, listed above, once each. The refusal of a team on a FAT disk and on a mapped drive was seen on the machine on 2026-12-25, in the form and from `schedule run-now`, and so was the refusal to restore a team's agent on FAT; no automated test uses a real FAT disk. What is left there is Interrupted work's row for such an agent, which has said since that it cannot come back. For the old console it means a paste with line feeds only, the same over ssh into a Windows deck, short and long, and Ctrl-Break in `connect`.
- **What nobody tried**: typing AltGr characters (they were only pasted), the filter field in the old console, stopping and starting the machine with agents running, a share on another machine, hooks that reach a deck that runs as administrator through Git Bash (each passed, but not together), and of the telemetry: tokens of agents that an agent started, Codex's own telemetry, and the launch mark (`src/launch_mark.rs`).

**With a signed-in agent:**

- **A real sign-in with each agent**, once. The stand-in shows neither the sign-in pages nor real models, nor Claude Code's auto mode, which asks the real service.
- **Antigravity and Devin**: Antigravity's hooks in the real `agy`, whether it gets its messages after a size change (its redraw in a Windows pane was not measured), and the shell Devin runs its hooks with.

**By a person on Windows 11:**

- **Fast Startup**, on a PC, since a cloud machine does not have it: which agents come back after "Shut down".
- **The VM checklist**, repeated by a person on Windows 11. It is in the body of PR [#2908](https://github.com/vfarcic/dot-agent-deck/pull/2908), which brought remote machines, Codex and Antigravity to Windows. Four of its items read differently now: closing the terminal leaves Codex running, as the desktop checklist says and item 10 does not; item 15 records `windows-amd64`, not `windows`; item 26 reads six SKIP, not seven; and in item 40 `remote add` gives up after the 10 seconds ssh may take to connect, while the overall time limit is `connect`'s and `remote doctor`'s.
- **The desktop checklist**, repeated by a person on Windows 11. It is in the body of PR [#2857](https://github.com/vfarcic/dot-agent-deck/pull/2857), under "For a person with a Windows desktop". Its items marked (later) need a published release. Do them on the first stable release with Windows builds, or on a pre-release after it, not on a pre-release before it ([why](#what-publishing-is-made-of)). Claude Code's card turns Idle a few seconds after `Esc`, but stays on Thinking when Claude Code had not answered anything yet, which is no Windows defect: it does so on Linux too ([After an interrupt](agent-messaging.md#after-an-interrupt)).
