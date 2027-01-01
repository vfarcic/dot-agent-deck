# Approving Project Commands

DOT Deck (`dot-agent-deck`) shows you what an orchestration of AI agents would run before it runs it for the first time, and again whenever that changes: a **Review project commands** review in the desktop app or the TUI, which you approve with **Approve and start** or `a`. From a terminal outside the deck, `dot-agent-deck trust approve` does the same.

A project's `.dot-agent-deck.toml` decides which commands the deck runs and which instructions it gives the agents, and a repository you clone, or a change someone pushes, can change that file. You approve each version of an orchestration's text once, and the deck remembers it while a team uses it and for 7 days after.

## When the deck asks

The deck asks before it starts an orchestration you have never approved, whose text is not one you approved, or whose approval [expired](#several-approved-versions):

- **Desktop app:** when you press **Activate orchestration** in [New agent](desktop/new-agent.md).
- **TUI:** when you pick an orchestration in the New Agent form (`Ctrl+n`) and press `Enter`, and when it recreates an orchestration tab from your saved workspace ([Restoring a saved workspace](#restoring-a-saved-workspace)).

Nothing starts while the review is open. The deck also opens the review when something else tries to start an unapproved orchestration, such as `dispatch` or a schedule ([Work that starts an orchestration on its own](#work-that-starts-an-orchestration-on-its-own)).

## What the review shows

- **Project:** the project's directory. For a linked git worktree, the main checkout's directory, with a **Config in:** line naming the worktree whose file is read.
- **Orchestration** and **State:** `not approved before`, `changed since you approved it`, or `approval expired: no running team used it for 7 days`.
- **Changes**, when the text changed since you approved it: one line such as `2 prompts changed, no commands changed`, and below it only what is different ([Review what changed](#review-what-changed)).
- For an orchestration you never approved, each role's `command`, `agent`, `start`, `clear`, `description` and `prompt` (its `prompt_template`) in full.
- **Daemon** (desktop app): the daemon the orchestration starts on and the approval is recorded on. Switching daemons closes the review.

Read them as commands that will run as you and instructions your agents will follow. Characters that could hide text, such as terminal control sequences, are shown as escapes (for example `\u{1b}`).

### Review what changed

When an orchestration changed since you approved it, the **Review project commands** review opens on the difference from the version the team in that directory was using, or else from the one you approved last:

- **Each changed role** shows the fields that differ: lines you approved that are gone start with `-`, new lines with `+`, and a long prompt shows only the lines around each change. A changed `command` or `agent` says `this is what runs as you`.
- **New and removed roles** show everything they run.
- **A new order** of the same roles is shown as the old and the new order.
- **Everything else** is only named, as `unchanged` fields or **Unchanged roles**.

Press `f`, or click **Full text** in the desktop app or `f full text` in the TUI, to read every role in full, and again to go back. Approving covers the full text from either.

Where only spacing changed, spaces are drawn as `·`. If the review shows the full text with `changed` and `new` marks and no **Changes** line, the daemon is older than your app or TUI: [upgrade it](installation.md#upgrading) to see the difference.

## Answer it

**Desktop app:** press **Approve and start**, or **Cancel** (or `Esc`) to start and remember nothing. If you cancel after pressing **Approve and start**, the approval may already be recorded: run `dot-agent-deck trust revoke` on the deck's host to undo it.

**TUI:**

| Key | What it does |
|---|---|
| `a` | Approve exactly the text shown and start (`a approve and restore` in a restore). |
| `Esc` | Cancel. Nothing starts and nothing is remembered. |
| `f` | Switch between what changed and the full text ([Review what changed](#review-what-changed)). |
| `↑` / `↓`, `PgUp` / `PgDn` | Scroll a long review. |

You can also click the footer's `a approve and start` or `Esc cancel`. In both clients, `Enter` does not approve, and a key pressed before the review appeared does not answer it. If the file changes while the review is open, the review shows the new text and you answer again. That second review, and one you opened with a click (`[Submit]` in the TUI, **Activate orchestration** in the desktop app), takes no key or click until you pause for a moment, so a held key or a double click cannot answer it. One you opened with `Enter` answers at once. If a key or click seems ignored, in the TUI or the desktop app, wait a second and try again.

## What is remembered

An approval covers one orchestration of one project and exactly the text shown: every role's `name`, `command`, `agent`, `start`, `clear`, `description` and `prompt_template`, after any [`extends`](orchestration-config.md#sharing-a-workflow-with-extends). Changing any of them by one character, or adding, removing or reordering roles, brings the review back. Comments, keys outside the roles and other orchestrations do not.

The project is the directory holding `.dot-agent-deck.toml`; every git worktree of a repository counts as its main checkout. So a [dispatched unit](dispatcher-mode.md) starts without asking when its worktree's file matches a version you approved. An orchestration without a `name` is remembered under the main checkout's name, which is the name to give `--orchestration`.

Approvals are kept per user on the machine the daemon runs on (for a [remote](remote-environments.md) daemon, the remote host), in `project-trust/approvals.json` in the deck's state directory, `~/.local/state/dot-agent-deck/` unless `XDG_STATE_HOME` or `DOT_AGENT_DECK_STATE_DIR` moves it ([Environment variables](configuration-environment.md#paths-and-endpoints)).

### Several approved versions

Approving a new version of an orchestration's text does not take back the ones you approved before. When two git worktrees of a project have different text for the same orchestration, approve each once, and the teams in both keep working.

An approved version counts while a running team uses it, and for 7 days after the last team using it stops, or after you approved it if no team used it. Then it expires: the next team that starts on it opens the review again, and unattended work is refused until you approve. This applies to an orchestration's only version too, so one that a schedule opens less than once a week asks each time, unless its team keeps running or you start it in between.

A team uses the version its directory's file reads now. While that file holds a change you have not approved, the version the team used before keeps counting, so you can go back to it.

See the versions and the teams using them, or take one back, with [`trust list` and `trust revoke --version`](#manage-approvals-from-the-command-line).

## Work that starts an orchestration on its own

These start an orchestration, or a role of one, without you choosing it in a client:

- a schedule firing, or **Run now**, for a schedule that opens an orchestration ([Schedules](scheduled-tasks.md));
- `dot-agent-deck dispatch` starting an orchestration ([Dispatcher Mode](dispatcher-mode.md));
- an orchestrator's `delegate`, `pane restart` and `pane spawn` ([Commands](orchestration-delegation.md#commands)), refused when the file changed since you started the orchestration.

If the orchestration is not approved as its file now reads, the attempt is refused, nothing starts, and the deck asks you in the desktop app and the TUI attached to it. Once you approve, the attempt goes through when it is tried again.

### Answering the deck's request

The deck shows the same review, led by a sentence that it refused to start the orchestration and an **Asked by:** line, such as `dispatch`, `delegate` or `scheduled task 'nightly'`. It takes no key or click until you pause for a moment, so typing or clicking you were in the middle of cannot answer it. If a key or click seems ignored, in the TUI or the desktop app, wait a second and try again.

- **Desktop app:** the dialog names the daemon and offers **Deny** and **Approve**. While you are in an agent's pane, a dialog or Settings, a **1 approval waiting · Review** button appears at the top instead; click it. With **All daemons** selected you see every watched daemon's requests.
- **TUI:** the review opens over what you are doing, with `a approve · Esc deny` in its footer. While another dialog is open, the footer says `1 approval waiting` and the review opens when you close it.

Approving closes the review, with no further message in either client, and starts nothing itself. Each agent whose attempt was refused gets an inbox notice that it was approved and can retry. A schedule is not told: it runs at its next fire, or now with `dot-agent-deck schedule run-now --name <name>`.

**Deny** refuses the attempt and its retries, and each waiting agent is told not to retry. The deck does not ask about that text again until the daemon restarts; you can still approve it from the New Agent form or with `trust approve`.

- Answering in one client closes the review in the others (`The approval request for orchestration 'team' was answered elsewhere.`), and so does `trust approve` or a change to the file.
- With no client attached, the request waits and appears when one attaches.
- Waiting requests and denials are forgotten when the daemon restarts; approvals are kept on disk.
- A desktop app or TUI from an older release shows no request: approve with the command the refusal prints.

### The refusal

Each refusal names the orchestration and project, says why, and gives the command that approves it from a terminal:

```text
orchestration 'team' of project /home/you/code/demo was never approved, so nothing from it was started. Its approval was requested in the deck: … Or approve it from a terminal outside the deck with: dot-agent-deck trust approve /home/you/code/demo --orchestration team
```

You see it where the attempt came from: an orchestrator's `delegate`, `pane restart`, `pane spawn` or `dispatch` fails with it, so the agent can tell you; `dot-agent-deck schedule list` prints `last fire refused at <time>: <message>` and the TUI's Schedules manager shows `refused` ([The TUI's Schedules manager](scheduled-tasks.md#the-tuis-schedules-manager)); and the daemon log has it at warning level.

### An orchestrator's instructions after compaction or `/clear`

When an orchestrator's conversation is compacted or cleared, its instructions are sent again ([Orchestration](orchestration.md#when-the-orchestrators-conversation-is-compacted-or-cleared)). For an orchestration started from the desktop app, by `dispatch` or by a schedule, they are the instructions approved at the start. For one opened in the TUI with `Ctrl+n`, the TUI sends them only when the orchestration is approved as its file now reads; otherwise the status line says `its instructions were not sent to its coordinator again` with the `trust approve` command. Approve or revert the file. If the roles themselves changed, the status line says `Open it again to use the new roles.`: open the orchestration again. If it says the instructions were re-sent `without a task`, give the orchestrator its task again.

## Manage approvals from the command line

Run these from a terminal **outside** the deck, on the machine the daemon runs on.

| Command | What it does |
|---|---|
| `dot-agent-deck trust list` | One line per [approved version](#several-approved-versions) with project, orchestration, version, date and state. Below it, the running teams that use it, or when it expires. A team that started or stopped shows within about 10 seconds. |
| `dot-agent-deck trust approve [<dir>] [--orchestration <name>] [--yes]` | Prints every role's text and then what changed since you approved it, and asks `Approve these commands and prompts? [y/N]`. `<dir>` defaults to the current directory; without `--orchestration` it covers every orchestration in the file. `--yes` approves without asking, for scripts. |
| `dot-agent-deck trust revoke [<dir>] [--orchestration <name>]` | Removes the approvals of that project or orchestration. The next start asks again, and unattended work is refused. |
| `dot-agent-deck trust revoke --version <version>` | Removes one approved version, named as `trust list` shows it; the first 6 characters are enough when they are unique. Other versions stay approved. A team using it cannot start or message its workers until you approve that text again. |

`trust list` prints, for example:

```text
/home/you/code/demo  team  version 3f9a1c0b7d42  approved 2026-12-29T09:12:44Z  current
    used by team 'Fix login' in /home/you/code/demo
/home/you/code/demo  team  version b81e55d2a9f0  approved 2026-12-27T15:03:10Z  changed
    used by no running team, expires 2027-01-04T18:20:05Z unless one uses it
```

The state compares the version with the file in the project's main checkout: `current` when it reads exactly that, `changed` when it reads something else (a worktree's version, or an older one), `missing` when the file or the orchestration is gone. `expired` means the version no longer counts.

`trust approve` refuses to run in a pane the deck started (`run it from a terminal outside the deck`), so an agent does not approve its own commands; without a terminal and without `--yes` it approves nothing. `list` and `revoke` work anywhere.

## Restoring a saved workspace

When the TUI recreates orchestration tabs from your saved workspace ([Resuming Sessions](session-management.md#resuming-sessions)), it shows the review, with `a approve and restore`, for each saved orchestration not approved as its file now reads. Each review takes no key or click until you pause for a moment, so a double click or a held key cannot answer the next one. Approving restores that tab; cancelling leaves it out, and it is offered again next time. To drop it for good, run `dot-agent-deck snapshot clear`. A saved orchestration its file does not define as saved is not restored, and the TUI prints `… was not restored` when you quit: open it again from the New Agent form.

## After upgrading

After upgrading from a release without the review, nothing is approved yet: each orchestration asks once when you open it, and schedules and `dispatch` runs that open one are refused until you approve it, in a client or with `dot-agent-deck trust approve`. Then `dot-agent-deck schedule run-now --name <name>` runs a refused schedule again.

### A daemon from an older release

Against a daemon from a release without the review, the desktop app starts no orchestration and names the command to run on the daemon's host; the TUI starts only orchestrations already approved and unchanged, and prints the approving command for the others. A client from such a release cannot show the review either. Upgrade the daemon ([Daemons](desktop/daemons.md)) or the client, or approve with `dot-agent-deck trust approve`.

## Changing a role's command from the desktop app

The desktop app does not edit a role's command. Edit the project's `.dot-agent-deck.toml`; the deck asks for the review at the next start, in either client.

## What the review does not cover

- **Programs running as you can approve.** Any program under your account can run `trust` or write the approvals file; the deck refuses `trust approve` only inside its own panes. Treat an agent with shell access as able to approve.
- **The daemon's environment chooses the approvals file.** Start the daemon from a shell of your own, not from inside a project's environment (such as a `devbox shell` that loads the project's `.env`), which could point `DOT_AGENT_DECK_STATE_DIR` at a file the project chose.
- **What an approved command runs next.** For `devbox run agent-coder`, the deck does not review `devbox.json`, scripts or build files.
- **What the agents can reach.** An approved team's agents run as you: [What an agent on your computer or a server can reach](substrate-credentials.md#what-an-agent-on-your-computer-or-a-server-can-reach).
- **Commands you start yourself**: a single agent's command, `dispatch --command`, or a schedule's own `command`.

## When it does not work

| What you see | What to do |
|---|---|
| The review opens for an orchestration in a worktree though you approved it in the main checkout | The worktree's file has other text. Approve it once; both versions then stay approved. |
| A schedule's status is `refused`, or `schedule list` says `last fire refused` | Approve in the review the deck opened, or with the command in the message, then run `dot-agent-deck schedule run-now --name <name>`. |
| The review says `approval expired`, or a refusal says `that approval expired` | No running team used that version for 7 days. Approve it again. |
| An orchestrator says `delegate` or `pane restart` was refused as not approved | The file changed after you started it. Approve the change, or revert the file. |
| The deck refused work but no review appeared | Attach a client, select **All daemons** or that daemon in the desktop app, or approve with the command in the refusal. A text you denied is not asked about again until the daemon restarts. |
| A refusal says `the user declined it in the deck` | Approve it from the New Agent form or with `trust approve` if you meant to allow it. |
| `trust approve` says `run it from a terminal outside the deck` or `there is no terminal to ask on` | Run it in your own terminal, or add `--yes` after reading the printed text. |
| The TUI says `The deck daemon is older than this TUI and cannot show the review prompt` | Approve with the command in the message, or upgrade and restart the daemon ([Recycling the daemon](troubleshooting.md#recycling-the-daemon)). |

See also [Troubleshooting → An orchestration is not approved](troubleshooting-orchestration.md#an-orchestration-is-not-approved).
