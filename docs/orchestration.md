# Orchestration

An orchestration is a team of agents that DOT Deck (`dot-agent-deck`) starts together from a `.dot-agent-deck.toml` file in your project: one role, the **orchestrator**, takes your request and hands tasks to the other roles, the **workers**, with `dot-agent-deck delegate`; each worker reports back with `dot-agent-deck work-done`. You talk to the orchestrator, and it runs the team. On your computer or a server, its agents [run as you](substrate-credentials.md#what-an-agent-on-your-computer-or-a-server-can-reach). To start one, open **New agent** in the desktop app or press `Ctrl+n` in the TUI, pick the project directory, and choose the `Orch: <name>` mode.

The desktop app shows an orchestration as an **ORCHESTRATION** group on its Dashboard, and the TUI opens it as an orchestration tab. It keeps running in the daemon when you close the desktop app or detach the TUI, and the workers' reports are in the orchestrator's pane when you come back. A video walkthrough of a coder → reviewer + auditor → release pipeline is at <https://youtu.be/ZIWWDDu02Ik>.

This page sets one up and covers working in it. The example uses the recommended `on_demand = true`, which starts workers only when the orchestrator gives them a task and can run several of one role at once ([On-demand workers](orchestration-on-demand.md)). Every key is in [Orchestration configuration](orchestration-config.md), the commands the roles run in [Delegation and messages](orchestration-delegation.md), and how messages reach each agent in [Message delivery](orchestration-delivery.md).

## Set up a three-role orchestration

This defines an orchestrator, a `coder` and a `reviewer` for one project, starts the orchestrator, and gives it a first request.

Before you start, [install](installation.md) DOT Deck, install and sign in to the agent CLI each role runs (the example uses `claude`; the deck also recognises `opencode`, `pi`, `codex` and `agy`), and install its hooks so role cards show live status ([Getting Started](getting-started.md)).

### 1. Write `.dot-agent-deck.toml`

Create `.dot-agent-deck.toml` in the project's root directory, the directory you will open the orchestration in. The role with `start = true` is the orchestrator:

```toml
[[orchestrations]]
name = "team"
on_demand = true

[[orchestrations.roles]]
name = "orchestrator"
command = "claude"
start = true
prompt_template = """
You coordinate the team. You never write or review code yourself; you delegate.

Workflow:
1. Delegate implementation to coder.
2. When coder reports done, delegate a review of the change to reviewer.
3. If reviewer reports blocking issues, send the exact findings to the coder that made the change, by its name (such as coder-1).
4. When reviewer is satisfied, summarise the result for the user and stop.

Workers start with no memory of this conversation. Put everything a worker needs in the task:
file paths, the spec, and the previous worker's findings.
"""

[[orchestrations.roles]]
name = "coder"
command = "claude"
description = "Implements features, fixes bugs, refactors code"
prompt_template = "Implement the requested change. Run the project's tests before reporting completion. If the project is a Git repository, commit your changes before you report."

[[orchestrations.roles]]
name = "reviewer"
command = "claude"
description = "Reviews code changes for correctness, style, and edge cases"
prompt_template = "Review the change. Report findings only; do not modify code."
```

`dot-agent-deck init` writes a two-role starter file of the same shape, and refuses to overwrite an existing one. Every key is in the [configuration reference](orchestration-config.md#configuration-reference).

**Check:** `dot-agent-deck validate` in the same directory prints `Config is valid.` Anything else is explained under [Validate your config](orchestration-config.md#validate-your-config).

### 2. Let the roles write files and run the deck's commands

The roles write files under `.dot-agent-deck/` and run `dot-agent-deck delegate`, `work-done` and `ack`. A plain `claude`, as in the example, asks you once in its pane; an unattended role that must ask each time waits at the prompt indefinitely. For a restricted tool allowlist, read [Context handoff and permissions](#context-handoff-and-permissions) first.

### 3. Start the orchestration

**Desktop:**

1. Open **New agent** from the Dashboard (or press `Ctrl+N` / `⌘N`) and choose the daemon.
2. Browse to the project directory (tagged **project**) and press **Use this directory**.
3. Under **Mode**, pick the `Orch: team` chip. There is no **Command** field: each role runs its own `command`.
4. Optionally type a **Name**, then press **Activate orchestration**.

The Dashboard shows an **ORCHESTRATION** group with the orchestrator's row, which has an **ORCHESTRATOR** badge. Each worker gets a row when it receives its first task. Click a row to open that role's terminal ([New agent](desktop/new-agent.md)).

**TUI:**

1. Run `dot-agent-deck` and press `Ctrl+n`.
2. Use `Enter` to step into directories and `Space` to select the project directory.
3. On the **Mode** field, press `Left`/`Right` (or `h`/`l`) until it shows `Orch: team`, then press `Enter`.

A tab named after the orchestration opens with the orchestrator's pane focused and its card in the left sidebar. Each worker gets a card and a pane when it receives its first task.

The first time, and again after its roles' commands, descriptions or prompts change, both clients show **Review project commands** before anything starts: read it, then press **Approve and start** in the desktop app or `a` in the TUI ([Approving Project Commands](project-trust.md)).

**Check:** `dot-agent-deck daemon status` lists `orchestrator (orchestrator)`, with the project directory as CWD. The workers are listed once they have a task.

### 4. Give the orchestrator a request

Type your request into the orchestrator's pane, for example *"Add input validation to the signup form and have it reviewed."*

**Check each hand-off:**

- When the orchestrator delegates, a worker named `coder-1` starts, and its row (desktop) or card (TUI) shows `✉1 queued`, then `✉ delivered` and a working status ([Delivery in the desktop app and the TUI](orchestration-delivery.md#delivery-in-the-desktop-app-and-the-tui)). A copy of the task is saved to `.dot-agent-deck/worker-task-coder-1.md`.
- When the coder finishes, it runs `dot-agent-deck work-done` with the task's id. The report appears in the orchestrator's pane and is saved to `.dot-agent-deck/work-done-coder-1.md`.
- The orchestrator then delegates to `reviewer`, which starts `reviewer-1`, with the same signs.

If a step does not happen, see [When something goes wrong](#when-something-goes-wrong). If a worker stops responding, the deck tells the orchestrator ([Idle Workers & Notifications](idle-workers-and-notifications.md)).

## Quick setup

Instead of writing the file yourself, ask an agent already running in the project to propose one. Both clients do this the same way.

1. Start an agent on the project directory with **Mode** set to **No mode** (**New agent** in the desktop app, `Ctrl+n` in the TUI; in a git repository **Mode** starts on **dispatcher**, one step to the left of **No mode**).
2. Ask it to generate the config:
   - **Desktop:** open the agent's pane and press **Generate config** in its header.
   - **TUI:** press `Ctrl+d`, select the agent's card and press `g`, or click **Generate** in the footer.

   With an existing `.dot-agent-deck.toml`, the control reads **Update config** (TUI `[Update g]`) and the agent proposes changes instead.
3. Choose **Yes** in the dialog. The agent picks roles from the [role library](orchestration-config.md#role-library), finds the commands that launch agents in the project (devbox scripts, Makefile targets, bare `claude` and so on), and proposes a config in its pane.
4. Tell it what to change. It writes the file only after you approve. Then run `dot-agent-deck validate`.

The request arrives as a deck message, so an agent that does not wake on its own needs a prompt first ([Which agents wake for messages](orchestration-delivery.md#which-agents-wake-for-messages)). If it fails, the notice or status line says why: `This daemon is too old to generate a config` means upgrading and restarting the daemon ([After upgrading](upgrading.md#after-upgrading)); for `Failed to send config prompt: <reason>`, fix the reason (after `no answer from the daemon within 15s`, check the agent's pane first); for `No active agent to send prompt to.`, pick a running agent.

## Working in an orchestration

### Navigating the orchestration tab

*The TUI's orchestration tab. In the desktop app, click a role's row in the ORCHESTRATION group to open its terminal.*

These keys work in command mode (press `Ctrl+d` first if you are typing in a pane):

| Key | Action |
|---|---|
| `Left` / `Right` (or `h` / `l`) | Previous / next tab |
| `1`–`9` | Focus role card N and its pane |
| `Ctrl+l` | Toggle the sidebar width between 34% and 25% |
| `Ctrl+z` | Zoom the focused pane to the whole frame; press again to return |
| `Ctrl+w` | Close the orchestration tab, stopping every role, after a confirmation |

`Ctrl+PageDown` / `Ctrl+PageUp` switch tabs from anywhere ([Keyboard Shortcuts](keyboard-shortcuts.md)). A background tab's label takes the colour of its most urgent role.

### Zooming the focused pane

`Ctrl+z` in command mode shows the focused pane over the whole frame; press it again to restore. While the border shows `[Z]`, the sidebar and its worker states are hidden.

### Prompt suggestions are off in workers

The deck starts Claude Code workers with prompt suggestions off, to save model requests. The orchestrator keeps your own setting ([Configuration](configuration-environment.md#set-by-the-deck)).

### Closing an orchestration

**Desktop:** the group's **Close** button (**Close all N roles**), or **Close orchestration** in any role's own close confirmation, which then asks the same (**Close agent** there closes that role alone). **TUI:** `Ctrl+w` on the orchestration tab. Either stops every role's agent.

### Restarting and spawning worker panes

The orchestrator brings workers back, or adds roles, when you ask or when it sees the need:

- **`dot-agent-deck pane restart <role>`** replaces the worker's agent with a fresh one and drops the task it owed. Without `--force` it restarts only a worker whose agent has exited. A running but hung worker is refused with `has not crashed; pass --force to restart a healthy pane`: look at its pane, and if it is stuck run `dot-agent-deck pane restart <role> --force`. To keep force-restarts your decision, say so in the orchestrator's `prompt_template`.
- **`dot-agent-deck pane spawn <role>`** starts a role that is in `.dot-agent-deck.toml` but not running in this orchestration: one you added to the file after it started, or one whose pane was closed. It is refused for a running role (to run two of a kind, add a role such as `reviewer2`, or use [on-demand workers](orchestration-on-demand.md)) and for the orchestrator. A renamed role is reachable under its new name only after you start the orchestration again.

Both run only in the orchestrator's pane, and are refused when the roles changed since you approved them, until you approve the change ([Approving Project Commands](project-trust.md#work-that-starts-an-orchestration-on-its-own)).

### When the orchestrator's conversation is compacted or cleared

When the orchestrator's conversation is compacted or cleared with `/clear`, the deck sends it its role again (its `prompt_template`, the workers, how to delegate and its task) so it keeps coordinating. For an orchestration opened in the TUI with `Ctrl+n`, that needs the TUI attached ([Approving Project Commands](project-trust.md#an-orchestrators-instructions-after-compaction-or-clear)).

| Orchestrator | After a compaction | After `/clear` |
|---|---|---|
| Claude Code | yes | yes |
| Codex | yes | no |
| OpenCode | yes | no |
| Pi | no | no |

Where the table says no, remind it yourself: type `Read .dot-agent-deck/orchestrator-context-<id>.md again and carry on coordinating`, naming the newest such file. If the orchestrator still does work itself, tell it so in its pane.

## Context handoff and permissions

A worker sees neither your conversation with the orchestrator nor other workers' results: a new on-demand worker, or a `clear = true` one, knows only the task and its `prompt_template`, and an on-demand worker given a follow-up, or a `clear = false` one, also keeps its earlier tasks. Workers usually share the project directory, so a task can point at files another worker wrote. Use the orchestrator's `prompt_template` to say what a task must contain (files, earlier findings), and give it a tracking file, such as a spec or checklist, to keep updated so a compacted orchestrator can resume.

For roles launched with a restricted tool allowlist:

- **Allow writing files**, for example `claude --allowedTools Bash Read Write`, or the role stops at an approval prompt each time it writes a task or report.
- **Match the full path.** The deck has agents run its commands by full path, such as `/home/you/.local/bin/dot-agent-deck work-done …`, so `Bash(dot-agent-deck work-done:*)` does not match. Write the rule against the path shown in the agent's pane.
- **Allow `ack` wherever you allow `work-done`**, or the worker stops at an approval prompt at the start of every task. The orchestrator needs `delegate` (and `pane` to restart workers) allowed the same way.

## Files the deck writes

The deck keeps its hand-off files in `.dot-agent-deck/` in the orchestration's directory (for a worker elsewhere, in that worker's directory). In a git repository it adds `.dot-agent-deck/` to `.git/info/exclude`; `.gitignore` is not edited.

| File | Contents |
|---|---|
| `orchestrator-context-<id>.md` | What the orchestrator is told: its `prompt_template`, the workers, how to delegate, and its task. |
| `worker-task-<role>.md` | The role's latest task. With `on_demand = true`, the name is the worker's, such as `worker-task-coder-1.md`. |
| `work-done-<role>.md` | The role's last report, named the same way. |
| `inbox-message-*.md` | The full text of a message too long to hand over whole; the agent gets an excerpt naming the file. |

When it writes an orchestrator context, the deck deletes most Markdown files there older than 14 days (`DOT_AGENT_DECK_COORDINATION_RETENTION_DAYS` changes the age; `0` turns it off), and keeps a long message's file about a day after the message is taken. Do not keep your own files there.

## More than one orchestration

A project can define several `[[orchestrations]]` blocks; the desktop app's **Mode** chips and the TUI's Mode field list them all. `extends` and `default` are in [Orchestration configuration](orchestration-config.md#several-orchestrations-in-one-file).

### Running several at the same time

Orchestrations in different directories run side by side. For parallel work on one project, give each its own git worktree (`git worktree add ../myproject-feature-x -b feature-x`) and start the orchestration there; a [dispatcher](dispatcher-mode.md) does this for you.

Two orchestrations in the same directory route tasks correctly but share the working tree and the task and report files, so two `coder` roles overwrite each other's. The TUI's New Agent form warns `This directory already runs an orchestration.` before you start one, and the desktop app's **New agent** shows a similar warning.

## When something goes wrong

General problems (hooks, spawning agents, remotes) are in [Troubleshooting](troubleshooting.md); the daemon log is described in [Enabling debug logs](troubleshooting.md#enabling-debug-logs).

### `DOT_AGENT_DECK_PANE_ID environment variable not set`

`delegate`, `work-done`, `dispatch` or `pane` was run outside a pane the deck started. Run it from a role pane.

### `… is the <role> role, not this orchestration's orchestrator, so it may not delegate`

Only the orchestrator can run `delegate`, `pane restart` and `pane spawn`. Check that exactly one role has `start = true` (`dot-agent-deck validate`).

### `the daemon holds no orchestration role for pane …`

The pane is not part of a running orchestration ([troubleshooting](troubleshooting-orchestration.md#an-orchestration-stops-being-able-to-delegate-the-daemon-holds-no-orchestration-role-for-pane-)).

### `delegate` says "reached no worker for role(s)"

- `--to` must match a role `name` exactly, including case. A renamed role keeps its old name until the orchestration starts again.
- A role added after the start, or whose pane was closed: have the orchestrator run `dot-agent-deck pane spawn <role>`.
- A `clear = false` worker that exited: run `dot-agent-deck pane restart <role>`, then delegate again.
- The orchestrator cannot delegate to itself or to another orchestration.

### `delegate` says "this delegate was NOT sent: every worker it reached still owes a work-done"

The worker has not reported its earlier task ([One task per worker at a time](orchestration-delegation.md#one-task-per-worker-at-a-time)). If you believe it did, look for a refused `work-done` in its pane.

### The team does not start and the TUI says "Team not started"

The deck could not write the team's instructions to the project's `.dot-agent-deck` folder, or cannot start a team there; the message says why, in the desktop app too. Fix it and start the team again (in the TUI, `Enter` submits the same form again):

- `.dot-agent-deck` is a file or a symlink, or the project is read-only.
- **Windows:** the project is on a FAT or exFAT disk, or in a network folder (also under a drive letter). Move it to an NTFS disk of the computer.

### The worker received the task line but never started

Check the inbox badge and what the card says it is waiting for ([Why a message is waiting](orchestration-delivery.md#why-a-message-is-waiting)). A delivered task the agent does not work on needs its pane inspected.

### A worker stops at an approval prompt at the start of every task

Its allowlist does not permit `ack`, writing files, or `work-done` by its full path. See [Context handoff and permissions](#context-handoff-and-permissions).

### A role card reads "No agent", or a Codex role stays blank until its first task

The role's `command` starts the agent through a launcher. Add an [`agent`](orchestration-config.md#declaring-the-agent-behind-a-launcher-command) line, or fix its spelling; `dot-agent-deck validate` names an unknown value.

### A role card says "Exited"

The role has ended. The desktop row and the TUI card say **Exited**, why, and the pane's **Last output**. Usually the role's command ended on its own: a launcher that fails in that directory, a binary missing from the daemon's `PATH`, or an agent that exits while loading, and the reason reads like `its command exited (code 1)`. The desktop app hides exited rows until you press **Show all**; a group whose roles have all exited has no **Close** button, so close it from the TUI ([Closing Agents](closing-agents.md)).

When the command ended on its own, run the role's `command` yourself in the orchestration's directory to see the error and fix it, then have the orchestrator run `dot-agent-deck pane restart <role>`, or start the orchestration again.

A role that runs in Agent Substrate can also end because the deck lost its agent. Its card then carries the `Substrate · link lost` mark and says `its Substrate link was lost`, and its **Last output** says what happened. [What an agent's badge says](substrate.md#what-an-agents-badge-says) explains the mark and what to do next.

### A delegated worker never came up

A `clear = true` worker restarted for a new task did not come up, so the task was not delivered. The orchestrator gets `⚠ delegated worker respawn failed` or `⚠ delegated worker never came up`. The usual cause is the role's `command`: run it yourself in the worker's directory and fix it, since re-delegating fails the same way until then.

### `pane restart` says "has not crashed; pass --force to restart a healthy pane"

The worker's agent is still running. Look at its pane; if it is stuck, run `dot-agent-deck pane restart <role> --force` ([Restarting and spawning worker panes](#restarting-and-spawning-worker-panes)).

### `pane restart` says the worker's working directory "is not a directory"

The worker's directory was deleted, or a file now has its path. Nothing was restarted. Put the directory back, or start the orchestration again from a directory that exists.

### `pane restart` says the prepared working directory "was replaced"

The project the desktop app started the role in was moved and replaced by another directory. Nothing was restarted. Move the original back, or start the orchestration again from the desktop app.

### `pane spawn` says the role "is already running in this orchestration"

`pane spawn` does not start a second copy. Give the second worker its own role name in `.dot-agent-deck.toml` (such as `reviewer2`) and spawn that.

### The orchestrator receives no report

If the orchestrator's agent exits, its pending reports are not moved to a replacement; each delegated report is also saved to `.dot-agent-deck/work-done-<role>.md`. An orchestrator's own `work-done` without `--done` reaches nobody.

### The orchestrator is told a report was "unsolicited"

A `work-done` without `--task-id` reaches the orchestrator as `Worker <role> sent a note. This report names no task, so the deck marked no task complete …` and completes no task. If the worker finished a delegated task, have it run `work-done` again with the `--task-id` from its task. A `--task-id` the deck cannot match is refused: see [`work-done` is refused, pending or unconfirmed](troubleshooting-orchestration.md#work-done-is-refused-pending-or-unconfirmed).

### The report went to a different file than `work-done-<role>.md`

A file the deck did not write was already at that path, usually the worker's own report. The deck leaves it alone, saves the report to a new file and tells the orchestrator where.

### The orchestrator does not know its workers, or a dispatched orchestration is refused

The deck will not write the orchestrator's context into a `.dot-agent-deck` that is a symlink or is writable by group or other. A dispatched orchestration is then refused with the reason; one started from the TUI opens without that context. Replace the symlink with a real directory, or run `chmod go-w .dot-agent-deck`, then start again.

### A `prompt_template` change has no effect

Changes apply to the next task. Check the file is in the orchestration's directory, the key is spelled `prompt_template` (unknown keys are ignored), and the role's `name` matches `--to` exactly.

## See also

[Idle Workers & Notifications](idle-workers-and-notifications.md) (reports about stuck workers), [Dispatcher Mode](dispatcher-mode.md) (an orchestration in an isolated copy of the repository), [Schedules](scheduled-tasks.md) (start one on a timer), [Configuration](configuration.md).

## Sections that moved to other pages

### Configuration reference

Moved to [Orchestration configuration](orchestration-config.md#configuration-reference).

### Declaring the agent behind a launcher command

Moved to [Orchestration configuration](orchestration-config.md#declaring-the-agent-behind-a-launcher-command).

### Validate your config

Moved to [Orchestration configuration](orchestration-config.md#validate-your-config).

### Where the file is read from

Moved to [Orchestration configuration](orchestration-config.md#where-the-file-is-read-from).

### Top-level keys

Moved to [Orchestration configuration](orchestration-config.md#top-level-keys).

### `[[orchestrations]]`

Moved to [Orchestration configuration](orchestration-config.md#orchestrations).

### `[[orchestrations.roles]]`

Moved to [Orchestration configuration](orchestration-config.md#orchestrationsroles).

### Role library

Moved to [Orchestration configuration](orchestration-config.md#role-library).

### Example orchestrations

Moved to [Orchestration configuration](orchestration-config.md#example-orchestrations).

### Code review pipeline

Moved to [Orchestration configuration](orchestration-config.md#code-review-pipeline).

### TDD cycle

Moved to [Orchestration configuration](orchestration-config.md#tdd-cycle).

### Sharing a workflow with `extends`

Moved to [Orchestration configuration](orchestration-config.md#sharing-a-workflow-with-extends).

### Which orchestration a schedule opens

Moved to [Orchestration configuration](orchestration-config.md#which-orchestration-a-schedule-opens).

### How delegation works

Moved to [Delegation and messages](orchestration-delegation.md#how-delegation-works).

### Commands

Moved to [Delegation and messages](orchestration-delegation.md#commands).

### One task per worker at a time

Moved to [Delegation and messages](orchestration-delegation.md#one-task-per-worker-at-a-time).

### Adding to a task in progress

Moved to [Delegation and messages](orchestration-delegation.md#adding-to-a-task-in-progress).

### What `clear` does to delivery

Moved to [Delegation and messages](orchestration-delegation.md#what-clear-does-to-delivery).

### Announcements and pooled jobs

Moved to [Delegation and messages](orchestration-delegation.md#announcements-and-pooled-jobs).

### Messaging an orchestrator from outside

Moved to [Delegation and messages](orchestration-delegation.md#messaging-an-orchestrator-from-outside).

### Find the orchestrator

Moved to [Delegation and messages](orchestration-delegation.md#find-the-orchestrator).

### Send a message

Moved to [Delegation and messages](orchestration-delegation.md#send-a-message).

### What the orchestrator sees

Moved to [Delegation and messages](orchestration-delegation.md#what-the-orchestrator-sees).

### When it is refused

Moved to [Delegation and messages](orchestration-delegation.md#when-it-is-refused).

### Delivery in the TUI and desktop app

Moved to [Message delivery](orchestration-delivery.md#delivery-in-the-desktop-app-and-the-tui).

### A lost task is re-sent into the same worker

Moved to [Message delivery](orchestration-delivery.md#delivery-in-the-desktop-app-and-the-tui).

### Which agents wake for messages

Moved to [Message delivery](orchestration-delivery.md#which-agents-wake-for-messages).

### A deck prompt waits while you have an unsent draft

Moved to [Message delivery](orchestration-delivery.md#a-deck-prompt-waits-while-you-have-an-unsent-draft).

### How the deck checks Claude Code's input box

Moved to [Message delivery](orchestration-delivery.md#how-the-deck-checks-claude-codes-input-box).

### How the deck checks Codex's input box

Moved to [Message delivery](orchestration-delivery.md#how-the-deck-checks-codexs-input-box).

### Turn the doorbell off for an agent

Moved to [Message delivery](orchestration-delivery.md#turn-the-doorbell-off-for-an-agent).

### Inspect delivery

Moved to [Message delivery](orchestration-delivery.md#inspect-delivery).

### Setting the delivery variables

Moved to [Message delivery](orchestration-delivery.md#setting-the-delivery-variables).
