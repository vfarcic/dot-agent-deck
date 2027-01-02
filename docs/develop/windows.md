# Native Windows

The command-line deck (the TUI, the daemon and the CLI) builds, runs and is tested on Windows, and **nothing is published for it**: releases build no Windows `.exe`, and the user docs say that native Windows is not supported and WSL is the way. That is the maintainer's decision of 2026-12-16 for PRD [#164](https://github.com/vfarcic/dot-agent-deck/issues/164): keep the code, and turn publishing on in a pull request of its own once [what is open](#what-is-open) is done.

`WINDOWS_BUILDS_PUBLISHED` in `src/self_upgrade/detect.rs` is the program's switch. While it is `false`, a copy running on Windows is one somebody built, so the upgrade dialog and `dot-agent-deck upgrade` say that no Windows builds are published instead of naming a file or a Scoop package. `windows_builds_are_published_everywhere_or_nowhere` in `xtask/linkage-check/src/release_workflow_wiring.rs` fails when the switch, the release's Windows legs, its Scoop steps and the CI job that goes with them do not agree.

**The Scoop manifests are still in the bucket.** Releases up to v0.52.3 updated them in `vfarcic/scoop-bucket`, each time naming a Windows file that release did not have, so `scoop install dot-agent-deck` fails. Since PR [#2857](https://github.com/vfarcic/dot-agent-deck/pull/2857) releases no longer update them, and they stay as the last release that did left them.

## Try a Windows build

- **Build it** on Windows: `cargo build --release`, then `target\release\dot-agent-deck.exe`. A clone needs its symlinks first ([Windows symlinks](windows-symlinks.md)).
- **Or take one from CI**, without a Rust toolchain: `gh workflow run ci.yml --ref <branch> -f linux_jobs=false -f build_macos=false`, then `gh run download <run-id> -n dot-agent-deck-x86_64-pc-windows-msvc-attempt-<n>` (or `aarch64`), where `<n>` is the run attempt that built it: 1, or higher if the job was rerun. It is kept for 7 days and reports the version `0.0.0-windows-release-check.<run-id>` ([Where `build-windows-release` runs](ci-on-demand.md#where-build-windows-release-runs)).

## What works

Since PRD [#2828](https://github.com/vfarcic/dot-agent-deck/issues/2828) a Windows daemon advertises the same capabilities as a Linux or macOS one: `DAEMON_CAPABILITIES` in `src/daemon_protocol.rs` is one list. A Windows daemon from before that PRD withholds some of them, so a client still has to read the list. [The user page below](#the-user-page-for-a-release-that-has-windows-builds) says what a user gets and which limits there are; these are the limits that need code:

| Not there on Windows | Where | What the user sees |
|---|---|---|
| Background commands | `platform::proc::process_table` answers `None` | No **Waiting** for background work |
| The check of an input box that something was typed into | `src/composer_probe/`, Linux only | As on macOS, the deck holds its notice until the next prompt |
| The load average | Windows has none | `unknown` |

## How it is built

How [messages reach an agent](agent-messaging.md#native-windows-prd-2828) and how [agents come back after a restart](agent-restore.md#windows) are on the pages of those subjects. The rest is here.

### Remote machines

`connect`, `remote add`, `remote upgrade`, `remote test` and `remote doctor` run the `ssh` of the machine they are typed on (`src/remote.rs`, `src/connect.rs`, `src/remote_test.rs`, `src/remote_tunnel.rs`).

- **`remote test` and the desktop app use no tunnel when either end is Windows** ([the app's side](desktop-gui-remote-decks.md#a-deck-with-windows-at-either-end)), because a Windows end has no Unix socket to forward. It runs `dot-agent-deck daemon proxy-stdio` on the remote machine over ssh, and the attach protocol goes through that process's input and output (`src/daemon_proxy_stdio.rs`). Its ssh process forwards no agent, X11 or Kerberos credentials, opens no configured port forward, shares no connection and runs no `LocalCommand`. A `ProxyCommand` starts programs of its own, which those settings do not reach. What reaches a jump host's ssh depends on the client. On macOS and Linux a generated ssh config carries the settings there too. A Windows client has none, so before each command it asks ssh how that command would be routed, and stops when a jump host is on the way. The desktop app on Windows does so before every ssh command it runs for a remote deck, the ones that check, start, install and restart it included. The terminal's `connect`, `remote add`, `remote upgrade` and `remote doctor` do not: the user types them, and they follow the machine's ssh config.
- **`remote doctor` skips six checks** about port forwarding and the host's `sshd -T` policy when either end is Windows, and still checks ForwardAgent, because `connect` forwards the agent whenever the ssh config asks.
- **Finding out that a host is Windows.** `remote add` asks `uname`, and when that fails `echo %OS%:%PROCESSOR_ARCHITECTURE%:$PSEdition`, which tells `cmd.exe` from PowerShell. It records `platform` (`windows-amd64` or `windows-arm64`) and the first path `where dot-agent-deck.exe` prints as `windows_binary`. When that finds none, `reg query` asks for the folder the desktop app's installer recorded (`APP_DECK` in `src/remote.rs`), because the installer adds nothing to `Path` and the user may have chosen the folder. **Test connection** looks in the same two places. Commands for a row without a `windows_binary` run `%USERPROFILE%\scoop\shims\dot-agent-deck.exe`.
- **`remote test` corrects a row.** When it fails at the transport, it probes the machine, records the platform it found and tries once more. It drops the recorded `socket`, and `windows_binary` from a row that is no longer Windows. It records a `windows_binary` it had to look for only once a daemon has answered through it. A change it could not write to the deck list fails the test.
- **A daemon on another pipe** is recorded as the row's `socket` (`\\.\pipe\…`) and handed to `proxy-stdio` as `DOT_AGENT_DECK_ATTACH_SOCKET`. The commands that check or restart the daemon set the same variable. A pipe whose name holds a `"`, `%`, `!`, `$`, backtick or anything but printable ASCII is refused and never put on a command line, whether or not the row records a platform. For a Windows row, the commands that check or restart the daemon, and `remote test` on the command line, also refuse a value that is not a named pipe. The desktop app's connection and its **Test connection** do not: they pass on a socket path they find in such a row. `cmd.exe` takes `$` and the backtick as written. They are refused because a pipe alone makes a row without a platform a Windows one, so the line can reach a POSIX shell or PowerShell before the machine has been asked what it is.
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
| Hooks of Claude Code, Codex and Antigravity | `tests/windows_hook_command.rs`, `windows_antigravity_hooks.rs` |
| Messages: receivers, the typed notice, a message to a dispatcher | `tests/windows_receivers.rs`, `windows_doorbell.rs` |
| Teams | `tests/windows_teams.rs`, `windows_team_runs.rs`, and `windows_doorbell_011` for delegating and reporting back |
| Agents and teams after a restart | `tests/windows_restore.rs`, `windows_launch_shim.rs`, `windows_shim_arguments.rs` |
| Commands the deck prints to be pasted into `cmd.exe` or PowerShell | `tests/windows_pasted_commands.rs` |
| Disks and memory of the host | `tests/windows_host_metrics.rs` |

**All of it passed on 2026-12-21** ([run 50765073036](https://github.com/vfarcic/dot-agent-deck/actions/runs/50765073036), on `2fa676f6d`): the Windows job ran 7,685 tests with 0 failures. The jobs for the other platforms passed in the same run, and so did both of `build-windows-release`.

A Windows machine as the remote is played by a stand-in for `ssh` and `cmd.exe` in `tests/e2e_remote_windows_host.rs`, which lane 1 runs on Linux. `build-windows-release` is the one job that builds ARM64 and links the C runtime in, and it runs on manual dispatch only.

### On a Windows machine

An agent went through both [checklists](#what-is-open) on a Windows Server 2025 desktop on 2026-12-19 and 2026-12-20, the second time with the build of `999eaa2a9`. Left out were the items that need a published release or Antigravity. Windows 11 was not used, and no agent was signed in.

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

Before publishing is turned on:

**On a Windows machine, with the stand-in for the model service:**

- **The fixes since `c441bf445`**, listed above, once each. The refusal of a team on a FAT disk and on a mapped drive was seen on the machine on 2026-12-25, in the form and from `schedule run-now`, and so was the refusal to restore a team's agent on FAT; no automated test uses a real FAT disk. What is left there is Interrupted work's row for such an agent, which has said since that it cannot come back. For the old console it means a paste with line feeds only, the same over ssh into a Windows deck, short and long, and Ctrl-Break in `connect`.
- **What nobody tried**: typing AltGr characters (they were only pasted), the filter field in the old console, stopping and starting the machine with agents running, a share on another machine, hooks that reach a deck that runs as administrator through Git Bash (each passed, but not together), and of the telemetry: tokens of agents that an agent started, Codex's own telemetry, and the launch mark (`src/launch_mark.rs`).
- **The fixes of the pass over the installed app** (PRD [#2829](https://github.com/vfarcic/dot-agent-deck/issues/2829)) that only a person at the machine can see: a Claude Code that starts at the full width of its pane every time, the look of the menu of a right click in a terminal (CI checks what it is about), that the Copy and Paste menu of a very short right click opens at the click while the mouse moves on, also with the display at 150 % and with the app zoomed in, that a right click in Codex types nothing and **Paste** in either menu pastes once, a Codex that was never prompted taking its first task while several agents start at once, a Claude pane that is opened again right after a question was answered, the title bar in each theme, and a first window that fits above the taskbar.

**With a signed-in agent:**

- **A real sign-in with each agent**, once. The stand-in shows neither the sign-in pages nor real models, nor Claude Code's auto mode, which asks the real service.
- **Antigravity**: its hooks in the real `agy`, and whether it gets its messages after a size change (its redraw in a Windows pane was not measured).

**By a person on Windows 11:**

- **Fast Startup**, on a PC, since a cloud machine does not have it: which agents come back after "Shut down".
- **The VM checklist**, repeated by a person on Windows 11. It is in the body of PR [#2908](https://github.com/vfarcic/dot-agent-deck/pull/2908), which brought remote machines, Codex and Antigravity to Windows. Four of its items read differently now: closing the terminal leaves Codex running, as the desktop checklist says and item 10 does not; item 15 records `windows-amd64`, not `windows`; item 26 reads six SKIP, not seven; and in item 40 `remote add` gives up after the 10 seconds ssh may take to connect, while the overall time limit is `connect`'s and `remote doctor`'s.
- **The desktop checklist**, repeated by a person on Windows 11. It is in the body of PR [#2857](https://github.com/vfarcic/dot-agent-deck/pull/2857), under "For a person with a Windows desktop". Its items marked (later) need a published release, so a pre-release is the way to do those. Claude Code's card turns Idle a few seconds after `Esc`, but stays on Thinking when Claude Code had not answered anything yet, which is no Windows defect: it does so on Linux too ([After an interrupt](agent-messaging.md#after-an-interrupt)).

**In CI:**

- **`build-windows-release` green** on a fresh dispatch. It passed for x86_64 and ARM64 in the run of 2026-12-21, but no pull request or push runs it, so this is the first step of turning publishing on.

## Turning publishing on

One pull request, because the check above refuses a part of it. The exact workflow text is in that test file, in `WINDOWS_AMD64_LEG`, `WINDOWS_ARM64_LEG`, `WINDOWS_BUILD_STEP` and `SCOOP_STEPS`, and the functions beside them show where it goes; the checks on the Windows release already run on that text.

1. `src/self_upgrade/detect.rs`: `WINDOWS_BUILDS_PUBLISHED` to `true`. Read the comments on it and on `Platform` again. The same constant makes the installed desktop app offer its own update, so the release has to carry `dot-agent-deck-desktop-windows-amd64.exe`, listed in `checksums-desktop.txt`, from its first Windows build on.
2. `.github/workflows/release.yml`, job `build`: the two Windows legs, the Windows build step before **Package**, `shell: bash` on **Package**, and `&& runner.os != 'Windows'` on the plain **Build** step. Give the Rust cache step `if: runner.os != 'Windows'`, because `ci.yml` proves these legs without a cache. A failed Windows leg then stops the Linux and macOS release too.
3. `.github/workflows/release-publish.yml`, job `publish`: the two Scoop steps after the Homebrew ones (they moved there from `release.yml`'s `finalize` with issue #2878). They need the `SCOOP_BUCKET_TOKEN` secret, so check that it is still registered and valid. The first release that runs them replaces the manifest in `vfarcic/scoop-bucket`, which until then names a Windows file its release does not have.
4. `.github/workflows/ci.yml`: `build-windows-release` on pushes to `main` again. In its `page-view-windows` job, take `continue-on-error` off the step that checks the view of a page with scripts on WebView2, and "not blocking" out of its name: a Windows user then depends on [what keeps such a page in](agent-page.md). That job is not a required check, so a failure there still does not block a merge until `page-view-windows` is in `REQUIRED_CHECKS` of `scripts/apply-branch-protection.sh` and a person has applied it ([governance](governance.md)).
5. The comments that say nothing is published: those two workflows, `.github/actions/windows-release-build/action.yml`, `.github/scripts/verify-baked-version.sh`, `Taskfile.yml`, `xtask/linkage-check/src/release_channel_vars.rs` and `src/platform/fsperm/mod.rs`.
6. The user docs: move [the user page below](#the-user-page-for-a-release-that-has-windows-builds) to `docs/windows.md`, with its service and upgrade parts in `docs/daemon-service.md` and `docs/upgrading.md`, and add it to `docs/published.toml`, `xtask/site/src/bundles.rs` and `xtask/docs-eval/questions.toml`. Then the platform statements in `README.md`, `site/landing/index.html`, `docs/installation.md`, `docs/getting-started.md`, `docs/remote-environments.md`, `docs/remote-requirements.md`, `docs/interrupted-work.md`, `docs/interrupted-work-restore.md`, `docs/session-management.md`, `docs/configuration-environment.md`, `docs/agent-hooks.md` and `docs/troubleshooting-agents.md`. Commit [`2d6214ac1`](https://github.com/vfarcic/dot-agent-deck/commit/2d6214ac1) in PR #2857 has all of them as they were written for a published preview, before there was a desktop app. [The desktop app's lines on published pages](#the-desktop-apps-lines-on-published-pages) has the rest.
7. **Decide whether the CLI on its own carries the newer console too.** The desktop installer puts `conpty.dll` and `OpenConsole.exe` beside `dot-agent-deck.exe` ([The console the panes run in](desktop-gui-packaging.md#the-console-the-panes-run-in)); the bare `.exe` and the Scoop package do not, so their panes run in Windows' own console. To ship it there, the Scoop package has to become an archive with the four files (the licence is one), because Scoop installs what the manifest's `url` names; its shim starts the program in the real folder, where the deck looks for them. `dot-agent-deck upgrade` replaces one file today and would have to replace all of them, or the bare `.exe` stays without. ARM64 needs the package's `arm64` files; the installer takes only x64. If they stay out, say in the user page that the two installs differ.
8. The maintainer docs: this page, [`ci-on-demand.md`](ci-on-demand.md), [`self-upgrade.md`](self-upgrade.md#windows), [`desktop-gui-packaging.md`](desktop-gui-packaging.md), [`windows-symlinks.md`](windows-symlinks.md), CLAUDE.md rule 5, and the `tag-release` and `publish-docs` skills where they list what a release publishes.
9. `changelog.d/164.feature.md`: the Windows builds are new to users then, and so are the parts of the deck made to work there.

### The desktop app's lines on published pages

What the published pages have to say about the app once its installer is in a release. Each line is as it goes on that page, its links included.

| Page | Change |
|---|---|
| `README.md`, `site/landing/index.html`, `docs/desktop/index.md` (its opening) | Name Windows x86_64 (`.exe`) beside macOS on Apple Silicon and Linux amd64, as a preview |
| `docs/installation.md`, Platform Support | The first line below, for native Windows |
| `docs/installation.md`, Desktop app | The second line below, in the table of assets. Remove "There is no desktop app for Windows yet." and link `windows.md#install-the-desktop-app` under a **Windows** heading |
| `docs/installation.md`, Uninstall | Link `windows.md#uninstall-the-desktop-app-on-windows` |
| `docs/upgrading.md`, What upgrading does for each install method | The third line below |
| `docs/desktop/index.md`, What you see on each outcome | The fourth line below |
| `docs/desktop/daemons.md`, The fields of a remote daemon | **Key file**: in the app on Windows, a path such as `C:\Users\you\.ssh\id_ed25519` too. **Jump host**: not from the app on Windows. **Daemon socket**: on a Windows host, a named pipe |
| `docs/desktop/daemons.md`, What a remote daemon must already have, and Start a daemon from the app | On a Windows host, install the deck and its daemon there; the app starts and upgrades neither. Link `../windows.md#a-native-windows-machine-as-the-remote` |
| `docs/brief.md`, Forms, filters, diagrams and charts | "This is in the desktop app, on Linux and on macOS 14 or newer" also names Windows, where such pages work |
| `docs/brief.md`, A press waits two minutes or longer | Name Windows beside macOS in the table's rows for Claude Code and Codex on macOS and for Antigravity: the deck checks no input box there either |
| `docs/desktop/daemons.md`, its opening | `remotes.toml` is in `%APPDATA%\dot-agent-deck` on Windows |

```markdown
| Windows native (x86_64, ARM64) | [Preview](windows.md#install-the-desktop-app) (`.exe` installer), x86_64 only | [Preview](windows.md), with known gaps; WSL is the fully supported way |
| Windows x86_64 (preview) | `dot-agent-deck-desktop-windows-amd64.exe` | Unsigned |
| Desktop app | The Windows installer | Downloads and checks the new installer, runs it without showing its window, and offers **Relaunch**. The `dot-agent-deck.exe` beside the app is upgraded with it. |
| The app, Windows installer | `Replaced <folder> with v<new>. Quit and reopen DOT Deck to run it.` and **Relaunch** | Press **Relaunch**. Your agents keep running. |
```

## The user page, for a release that has Windows builds

**Not published, and not true of any release today.** This is the page written for users, kept for the pull request that turns publishing on.

DOT Deck (`dot-agent-deck`) runs on Windows in two ways: inside WSL, which is the fully supported way, and as a native Windows program, which is a **preview**. The preview has both clients: the [desktop app](#install-the-desktop-app) for x86_64, and the terminal UI with the daemon and the CLI for x86_64 and ARM64. For the desktop app, run its installer; for the terminal UI, run `scoop install dot-agent-deck` ([Install with Scoop](#install-with-scoop)) and start it with `dot-agent-deck`.

**What "preview" means here:** the Windows builds are tested automatically, and the main parts were tried on a Windows machine, with agents that were not signed in. Nobody has used them for daily work yet. Please [report](https://github.com/vfarcic/dot-agent-deck/issues) what works and what does not.

### WSL or native Windows

| | Inside WSL | Native Windows (preview) |
|---|---|---|
| Support | The same as on Linux | Preview, with the gaps on this page |
| Desktop app | No | Yes, on x86_64: [Install the desktop app](#install-the-desktop-app) |
| Terminal UI and CLI | The [Linux binary](../installation.md#download-binary), inside WSL | [Scoop](#install-with-scoop) or the [`.exe`](#install-the-exe) |
| Agents | The ones the deck supports on Linux | See [Which agents work on native Windows](#which-agents-work-on-native-windows) |
| Teams of agents, and getting agents back after a restart | Yes | Yes, with [limits for teams](#teams-of-agents-on-native-windows) and [for getting agents back](#getting-agents-back-on-native-windows) |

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

### Install the desktop app

The desktop app for Windows is one installer for x86_64, `dot-agent-deck-desktop-windows-amd64.exe`. It installs DOT Deck for your Windows account and needs no administrator rights.

1. Download it from the [latest release](https://github.com/vfarcic/dot-agent-deck/releases/latest).
2. **It is not signed**, so check where it came from before you run it, with the [GitHub CLI](https://cli.github.com/), and run it only if this reports a verified attestation:

   ```powershell
   gh attestation verify dot-agent-deck-desktop-windows-amd64.exe `
     --repo vfarcic/dot-agent-deck `
     --signer-workflow vfarcic/dot-agent-deck/.github/workflows/release.yml
   ```

3. Run it. Because it is not signed, Windows may show **Windows protected your PC** and say that it "prevented an unrecognized app from starting". When the check in step 2 passed, click **More info**, make sure that the app named there is `dot-agent-deck-desktop-windows-amd64.exe`, and click **Run anyway**. The publisher reads **Unknown publisher**.
4. Follow the installer:
   1. **Welcome to DOT Deck Setup**: click **Next**.
   2. **Choose Install Location**: keep `%LOCALAPPDATA%\DOT Deck`, or click **Browse** and choose another folder, on a drive with a letter, without a `%` in its path and with a path of fewer than about 90 characters. **Next** installs at once. Setup refuses a folder that does not fit and installs nothing: click through to the end, start Setup again and choose another one.
   3. **Installation Complete**: click **Next**.
   4. **Completing DOT Deck Setup**: choose whether to run DOT Deck now and whether to create a desktop shortcut, and click **Finish**.

   The app shows its window with Microsoft's WebView2. When the computer has none, the installer downloads it, so stay online. The bar stands still while it does.
5. Open **DOT Deck** from the Start menu, unless Setup already did. When no daemon runs, the Dashboard says **No daemon is running on this machine.** Press **Start daemon** and confirm.

**Check it worked:** the Dashboard's **Local daemon** section lists your agents, or says **No agents are running yet**.

The app is in `%LOCALAPPDATA%\DOT Deck`, with a `dot-agent-deck.exe` of the same version beside it, which the app uses for the daemon. `conpty.dll` and `OpenConsole.exe` there are Microsoft's console, which your agents' terminals run in: keep them together. That folder is not on your `Path`. Where the app tells you to run a command and there is no `dot-agent-deck` on your `Path`, it shows the command with that copy's full path, ready to paste into PowerShell or the Command Prompt. To run another command with it, name it in full, for example in PowerShell:

```powershell
& "$env:LOCALAPPDATA\DOT Deck\dot-agent-deck.exe" daemon status
```

For the terminal UI in every terminal, also install the CLI [with Scoop](#install-with-scoop) or as [the `.exe`](#install-the-exe), at the app's version.

#### Upgrade the desktop app on Windows

Upgrade from the app, as on macOS and Linux: press the upgrade button at the bottom of the rail or **Upgrade…** on the Dashboard's banner, then **Upgrade** ([Upgrade the app](../desktop/index.md#upgrade-the-app)). The app downloads the new installer, checks it and runs it without showing its window, while DOT Deck stays open. Press **Relaunch** to change to the new version.

- **Your agents keep running**, on the daemon they started in. After **Relaunch**, the app offers to restart an older daemon, and asks first when agents are running.
- **When the upgrade fails**, the dialog says why, and whether the old version is still installed or something was left changed. If another program, such as a virus scanner, had one of the files open, try again in a moment.
- **A copy the installer did not put there**, such as a folder you copied from another computer, is not upgraded in place. The dialog gives the address of the installer instead.
- **You can also run a newer installer yourself.** It asks you to close the app first. It does not stop the daemon.

#### Uninstall the desktop app on Windows

1. Stop the daemon if you want your agents to end now: uninstalling does not stop it. Press **Stop daemon** in the Dashboard's **Local daemon** section.
2. Close DOT Deck.
3. Open Windows' **Settings**, then **Apps** → **Installed apps**, find **DOT Deck**, open its **…** menu, choose **Uninstall** and confirm.
4. The uninstaller names the folder it removes DOT Deck from. Click **Uninstall**.

**Your agents' settings are cleaned up too**: the uninstaller removes the hooks this copy added for Claude Code, OpenCode, Codex and Antigravity. The hooks of another copy, such as Scoop's, stay. An upgrade keeps all of them. If you left the daemon running and an agent starts in it before you sign out, that agent's hooks can come back.

**When some hooks could not be removed**, the uninstaller says so at its end: `Some of the hooks that DOT Deck added to your agents' settings could not be removed`. That happens when an agent's settings file is a link to another file, for example. Open that agent's settings file and delete the entries that run the `dot-agent-deck.exe` the message names; until then the agent can report an error for each of them.

**With the daemon still running, the uninstaller asks first**: `DOT Deck's daemon is still running, and your agents run in it.` **OK** uninstalls the app and leaves the agents running until you sign out of Windows; the files they use go the next time you sign in. **Cancel** changes nothing. With the app still open, it asks about that too, and **Cancel** there also leaves everything as it was, your agents' hooks included. If you renamed or moved DOT Deck's folder after installing, the uninstaller may instead tell you that some files stay: delete the folder it names yourself after you sign in the next time.

If `daemon install` set the daemon up [from the app's copy](#run-the-daemon-as-a-service), uninstalling removes that task too. A task that runs another copy, such as Scoop's, stays.

**Your settings and sessions stay**, for when you install DOT Deck again, also when you tick **Delete the application data**, which covers only what the app's window stored. To remove them, stop the daemon and delete these two folders. A CLI you installed separately uses them too.

| Folder | What is in it |
|---|---|
| `%APPDATA%\dot-agent-deck` | Settings, the list of remote daemons, schedules |
| `%LOCALAPPDATA%\dot-agent-deck` | What the deck needs to bring agents back, and its logs |

### Which agents work on native Windows

| Agent | Starts | Shows its status on the card |
|---|---|---|
| Claude Code | Yes | Yes, with Claude Code 2.1.139 or newer |
| OpenCode | Yes, see below for an empty screen | Yes |
| Pi | Yes | [Yes](#pi-on-native-windows) |
| Codex | Yes | Yes |
| Antigravity | Not tried yet | Should, not tried yet |

An agent without status still has its card and its pane, and you can work with it there. The card does not tell you when the agent is working, waiting for you or finished.

- **Claude Code**: `claude --version` shows which one you have. If it is older than 2.1.139, update it and run `dot-agent-deck hooks install --agent claude-code` once.
- **Codex** gets the deck's notices only when it is 0.175.0 or later on a Windows whose console supports pasting into it, runs as `codex.exe`, and binds none of the notice's letters; otherwise its card says why, and it takes its messages at your next prompt ([troubleshooting](../troubleshooting-messages.md#a-codex-card-on-windows-says-the-deck-cant-type-its-notice)). After its pane changes size, a message for Codex, such as a worker's report, can wait, for example when you dismissed the notice `⚠ 1 warning · f2 to view` in its last row. Send Codex a prompt and it takes its messages then, or restart it. On a busy computer, for example while several agents start at once, a Codex can miss the check it makes at its start and then gets no notice until you restart it: its card says that the console hands the notice over as separate keys, and it takes its messages at your next prompt. When you run `dot-agent-deck wrap -- codex` yourself with a part of its output redirected to a file, that part still goes to the console.
- **Antigravity**: the deck installs its hooks into `%USERPROFILE%\.gemini\config\hooks.json`. On macOS and Linux the card also shows the final reply of a finished turn; on Windows it does not.
- **OpenCode** can stay on an empty screen when it starts, because an install of its own stopped half way. Close the agent, delete `node_modules` in OpenCode's config folder (`%USERPROFILE%\.config\opencode`) if it is there, run `npm install @opencode-ai/plugin@<version>` in that folder with the version `opencode --version` prints, and start the agent again.

#### An agent does not start

Give the deck the name you type in a terminal, such as `claude` or `opencode`; that works for an agent you installed with npm too. If the deck says that the command `was not found`, the agent is not in a folder on your `Path`, or its installer put only a script there that Windows cannot run. Install the agent, or give the deck the full path to its `.exe` or `.cmd`. After you change `Path`, restart the daemon from a new terminal with `dot-agent-deck daemon restart`.

#### Pi on native Windows

The deck reads Pi's status through an extension it puts in Pi's folder, `%USERPROFILE%\.pi\agent`, or the folder `PI_CODING_AGENT_DIR` names. There is nothing to set up. If you install Pi while the deck is running, restart the daemon with `dot-agent-deck daemon restart`.

#### Pasting text

Text you paste arrives as one paste, however many lines it has, and is not sent until you press Enter. A paste into one of the deck's own fields, such as the name in the New Agent form, becomes one line. When you reach a Windows machine over ssh from Windows Terminal, the deck cannot tell a paste of fewer than 20 characters from typing, so a line break in one counts as Enter. The old Windows console window marks the start and the end of a paste, and the deck reads those marks, so there it does not go by the number of characters. If the connection stops for more than 5 seconds in the middle of such a paste, the deck hands on what has come; a line break after that which arrives on its own can count as Enter. At the Windows machine itself only one short line, under 10 characters with a line break at its end, is taken for typing, so pasting it can send it.

### Teams of agents on native Windows

[Orchestrations](../orchestration.md), teams of agents started together, work as on macOS and Linux: start one from the New Agent form, with `dot-agent-deck dispatch --orchestration` or on a schedule.

- **Write role commands for `cmd.exe`.** `%NAME%` and double quotes work in a role's `command`; `$NAME`, single quotes and `exec` do not. A command that works on every system is the agent's name with its options, such as `claude --model sonnet`.
- **Keep the project in a folder of this computer, on a disk formatted with NTFS.** A team starts neither in a network folder or a drive connected to one, nor in `\\wsl.localhost`, nor on a FAT or exFAT disk such as many USB sticks, and the path may have at most 258 characters. The deck says which of these it is. For a project inside WSL, run the deck in WSL. The deck does not start a saved team in such a place either: it says why and keeps the team, so move the project and open the deck again.
- **A single agent does start in a network folder or on a FAT disk.** In a folder whose path starts with `\\`, its command must be one program with its options, such as `claude --model sonnet`. For a longer command line, a `.cmd` file or a pane without a command, the deck says `connect the share to a drive letter, …`: do that with `net use Z: \\server\share` and start the agent in `Z:`.
- **`the deck cannot keep other accounts from changing` the project's `.dot-agent-deck` folder** usually means that another account made it. Delete or rename that folder and start the team again.
- **`prepare the orchestration again`** means that the project folder or its configuration changed while the team was starting. Start the team again.

### Getting agents back on native Windows

When the deck restarts, after an upgrade or a crash for example, it brings your agents and teams back with their conversations, as on macOS and Linux. [Interrupted work](../interrupted-work.md) lists what did not come back and offers to restore it.

- **After "Shut down", agents may come back by themselves at your next sign-in.** With Fast Startup, which many PCs have turned on, Windows does not count shutting down as a restart. After **Restart** they are listed for you to restore instead. To leave them listed every time, run `dot-agent-deck config set daemon.restore_after_restart false`.
- **`where claude` lists a program of the deck first** when you run it in one of the deck's panes. The deck starts your agents through small programs of the same name, in `%LOCALAPPDATA%\dot-agent-deck\telemetry\bin`; each one starts the agent you installed.
- **`Won't come back after a restart: the deck's launcher could not be set up or was removed; the deck's log says more. Restart the deck to set it up again.`** on a card means that those programs are missing, for example because an antivirus program took them away. The agent itself works. Allow that folder in your antivirus program, restart the deck, and start the agent again.
- **`not started through …: an argument holds a line break`**, **`… an argument has a quote with a blank after it`**, or that the arguments are too long, means that the agent is started by a batch file that is not npm's own (pnpm's, yarn's, an older npm's or one of your own), with text on its command line that it cannot pass on safely. A quote with a blank after it could reach the agent as more than one argument. Install the agent with npm, put the agent's `.exe` on your `Path`, or put the text in a file and have the agent read that.
- **`can be changed by Authenticated Users, so the deck did not bring this agent back on its own`** in Interrupted work means that every user of the computer can change the agent's folder. That is so for each folder made directly under `C:\`, such as `C:\shop`, until you close it. You can always restore the agent yourself. To have the deck do it, keep your projects in your user folder, or close the folder to others: `icacls C:\shop /inheritance:d`, then `icacls C:\shop /remove:g *S-1-5-11 /T`.
- **`The deck runs as administrator, and as far as it knows this agent did not`**: a deck you start as administrator, or as an administrator over ssh, does not give that right to agents that did not have it. Restore them yourself, or start the deck as you usually do.

### What native Windows does not do yet

- **The load average**: the TUI's **Host of this deck** overlay and the desktop app's **Host** pane show the disks and the memory, and **Load per core** reads `unknown`, because Windows has no load average.
- **Background commands** an agent leaves running are not counted, so its card does not read **Waiting** for them.
- **Text you typed into an agent's box and did not send** holds the deck's messages back until you send a prompt, as on macOS.
- **The desktop app on ARM64.** Its installer is for x86_64 only, and nobody has tried it on an ARM64 computer. The terminal UI and the CLI have an ARM64 build.

### Remote machines from native Windows

From native Windows you can work with a deck on a Linux or macOS machine: `dot-agent-deck remote add` registers it and `dot-agent-deck connect` opens it, as in [Remote Environments](../remote-environments.md). They use the `ssh` on your `Path`, such as the OpenSSH client that comes with Windows. Run them in a terminal on the Windows desktop: typed inside an ssh session, `remote add` can hang.

The desktop app on Windows shows the agents of Linux, macOS and Windows machines beside your own. Add a machine as on the other systems, in **Settings → Daemons → Add a daemon** ([Daemons](../desktop/daemons.md#watch-a-daemon-on-another-machine)). ssh reads its settings from `%USERPROFILE%\.ssh\config`. What is different from the app on macOS and Linux:

- **A jump host does not work.** With one in **Jump host**, or as `ProxyJump` in your ssh config, the app does not connect, runs nothing on that machine and says `… from Windows DOT Deck does not connect through a jump host yet …`. Use that deck from Linux or macOS, or reach its machine without a jump host.
- **Key file** takes a path such as `C:\Users\you\.ssh\id_ed25519`, or one starting with `~/`. The path cannot contain a space.
- **ssh logs in again for each terminal you open and each action**, instead of once for the machine. So use a key that ssh can use without asking you: a security key you have to touch asks each time.
- **Port forwards from your ssh config are not opened** by the app, so a [reverse tunnel](../remote-recipes.md#reaching-networks-only-your-laptop-can-see) it would open from macOS or Linux is not there.

These are the differences of the commands in a terminal:

- **`remote test` needs a recent release on the remote machine.** With an older one it says `Run: dot-agent-deck remote upgrade <name>`.
- **`remote test` does not run through a jump host**: it stops and says so. Test such a deck from Linux or macOS.
- **Give an identity file by its full path**, such as `C:\Users\you\.ssh\id_ed25519`. A relative path, or one such as `C:id_ed25519`, is refused.
- **`remote doctor` reads SKIP for six checks** about ssh port forwarding and the remote ssh server's settings for it, which a connection from Windows does not use.

### A native Windows machine as the remote

From Linux, macOS or Windows, `dot-agent-deck connect` can open the terminal UI of a deck on a native Windows machine. The desktop app shows its agents beside your local ones.

1. On the Windows machine, install the deck: the [desktop app](#install-the-desktop-app), or the CLI [with Scoop](#install-with-scoop). `remote add` and `remote upgrade` do not install one there.
2. Leave the ssh server's shell at `cmd.exe`, its default. `remote add` refuses a machine whose shell is PowerShell, and says how to switch it back.
3. From your machine, run `dot-agent-deck remote add <name> <user>@<host> --service`. It registers the deck the Windows machine finds first on its `Path`, or else the one the desktop app brought, installs the hooks there and, with `--service`, sets the daemon up to start at logon.
4. Run `dot-agent-deck remote test <name>`, then `dot-agent-deck connect <name>`. In the desktop app, the machine is in the Dashboard's **Daemon** selector.

You can also add the machine in the desktop app, in **Settings → Daemons → Add a daemon**, once steps 1 and 2 are done. Leave **Daemon socket** empty and press **Test connection**: it finds out that the machine runs Windows and where the deck is.

- **No daemon runs there**: a daemon started over ssh would end with the ssh session, so neither `connect` nor the app's **Start daemon** starts one. Run `dot-agent-deck daemon install` on the Windows machine. The daemon runs only while that user is signed in to its desktop; an ssh session does not count.
- **Upgrade the deck on the Windows machine itself**: `remote upgrade` and the app's **Upgrade** refuse, and say so.
- **From the desktop app on macOS and Linux**, as [from Windows](#remote-machines-from-native-windows), ssh logs in again for each terminal you open and each action, and the port forwards in your ssh config are not opened. A jump host works from macOS and Linux.
- **`remote test` says the deck could not be started**: install it there, or run `remote add` again when it has moved. If the machine itself changed, for example from Linux to Windows, `remote test` notices and corrects your deck list.
- **The deck's folder there** may have only letters, digits, spaces and `._+-\()` in its path.

### Run the daemon as a service

This is part of the native Windows **preview**; see [this page](#the-user-page-for-a-release-that-has-windows-builds) for what else works there. The service is a Task Scheduler task. It runs as you, without administrator rights, and starts when you log in. Its name is `dot-agent-deck-daemon-` and your account's ID, so it stays the same if your user name changes. Install prints the name, in something like:

```
registered task dot-agent-deck-daemon-S-1-5-21-1004336348-1177238915-682003330-1001 from C:\Users\you\AppData\Local\dot-agent-deck\daemon-task.xml (runs C:\Users\you\.local\bin\dot-agent-deck.exe daemon supervise at logon)
the daemon is running as task dot-agent-deck-daemon-S-1-5-21-1004336348-1177238915-682003330-1001
```

Use that name wherever this page says `<task name>`.

The XML file in that line is a copy of the task definition for you to read; Task Scheduler keeps its own. The daemon's output goes to `daemon.log` in `%LOCALAPPDATA%\dot-agent-deck`. If the service misbehaves, check `schtasks /Query /TN <task name> /V /FO LIST` and that log, and please report it.

- **It starts at logon, not at boot**, and stops when you log off. An unattended machine needs automatic sign-in to come back after a reboot.
- **A crash or a kill starts it again** about two seconds later, and an upgrade restarts it on the new release, as on Linux. Either way the agents it ran end, and the new daemon [brings them back with their conversations](#getting-agents-back-on-native-windows). Battery power, idle time and running for days do not stop it.
- **`daemon stop` stops it until your next logon**, also with `--force`, or until you run `schtasks /Run /TN <task name>`.
- **Keep the deck on a local disk, where only you and administrators can change files**, such as a folder in your user profile or a Scoop install without `--global`. The task runs the deck as you at every logon, so `daemon install` refuses a copy someone else could replace: one another account on the computer can change, one on a network path or a mapped network drive, and one on a disk without file permissions, such as a FAT or exFAT USB drive.
- **A console window can appear for a moment** when the task starts at logon.
- **Variables from the installing shell** (the socket, state and file locations and the doorbell overrides listed above) are saved in the task. Credentials are not; see [Credentials and other environment](../daemon-service.md#credentials-and-other-environment).

**Windows:** set them as user environment variables (`setx ANTHROPIC_API_KEY sk-ant-...`, or Settings → System → About → Advanced system settings → Environment Variables). The task picks them up from its next start: your next logon, or after `dot-agent-deck daemon stop` and `schtasks /Run /TN <task name>`, with the name `daemon install` printed.

#### When `daemon install` refuses or fails

- **`daemon install` says no daemon answered in time.** The task runs only while you are signed in to the Windows desktop, so over ssh to a computer where you are not, it waits: sign in there once. Otherwise, run `schtasks /Query /TN <task name> /V /FO LIST`, with the name `daemon install` printed, and read `daemon.log` in `%LOCALAPPDATA%\dot-agent-deck`. If the task runs, your shell and the task disagree about the daemon's location: run `daemon install` from a shell without `DOT_AGENT_DECK_SOCKET` or `DOT_AGENT_DECK_ATTACH_SOCKET` set, or with the values the task should use.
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
- **Stopping an agent is abrupt.** The deck cannot ask an agent to finish on Windows. When you close one, the deck waits a few seconds and then ends it and what it started. Let an agent finish saving before you close it.
- **What an agent leaves running ends with the daemon.** A development server an agent started and left in the background ends when you close that agent, and also when the daemon stops, restarts or crashes. Start a server you want to keep in a terminal outside the deck.
- **Restart the deck from outside it.** A TUI you start in a shell pane of the deck, and a daemon started in a pane, end with that pane. So when a TUI in a pane finds a daemon of another version, it does not restart it: it says `Nothing was stopped` and asks you to run it from a terminal outside the deck.
- **A process can outlive its agent.** A process the agent starts in its very first moments can keep running after you close the agent. End it in Task Manager.
- **`TERM` is `xterm-256color` in a pane**, as in a Unix terminal, unless you set `TERM` yourself. Windows sets none, and some agents then draw a simpler screen that the deck cannot read.
- **Copying.** Text you select in the TUI goes to the Windows clipboard. Over `dot-agent-deck connect` it reaches your clipboard only through the terminal, so use Windows Terminal; the older console window may ignore it.

### Who else can reach your deck

The deck belongs to your Windows account, not to one sign-in: if you are signed in twice, for example at the desk and over Remote Desktop, both sessions use the same daemon and see the same agents.

A deck you start as administrator is the exception: only programs that also run as administrator can connect to it, because its agents run with those rights. A TUI or a `dot-agent-deck daemon stop` in an ordinary terminal then says `Windows refused access to the deck`. Start the TUI from an administrator terminal too, or stop the deck there with `dot-agent-deck daemon stop` and start it again from an ordinary one, which is the better choice unless an agent needs administrator rights. A deck started over ssh by an administrator runs as administrator.

The other way round is allowed: a TUI or a command you run as administrator can use the deck you started without those rights. It trusts whatever program of yours answers as the deck, and while no deck runs, any program you run could take that place. Such a program would see what you type into the administrator TUI and what its commands send, and decide what they show. `dot-agent-deck daemon stop --force` ends a process only when it is yours and is a `dot-agent-deck` program; otherwise it names what it found and ends nothing. To avoid the question, start the deck and everything that connects to it with the same rights.

Another ordinary user of the computer cannot connect to your daemon, so they cannot read or control your agents through it, and your deck refuses to talk to a daemon another user runs in its place. Such a user can stop your deck from starting, by taking its names first. The daemon then reports that the named pipe `already exists — another daemon (or another user) holds it`: check for a daemon of your own with `dot-agent-deck daemon status`, and if there is none, ask the other user or an administrator.

This protects the connection, not your files. Keep `dot-agent-deck.exe`, the deck's configuration and any folder you set with `DOT_AGENT_DECK_STATE_DIR` where only you and administrators can change files, such as your user profile. `dot-agent-deck daemon install` refuses a program that someone else could replace, and so does `dot-agent-deck hooks install`: it skips such a copy for one only you can change, and fails, naming the file or folder and who can change it, when there is none. For Codex and Antigravity, whose hooks run in PowerShell or `cmd.exe`, it also refuses a deck whose path holds `%` or `!`, and for Codex `$` or a backtick, which those shells would read as something else, and leaves the agent's hook file as it was; install the deck in a folder without those characters.
