# Orchestration

An orchestration is a team of agents that DOT Deck (`dot-agent-deck`) starts together from a `.dot-agent-deck.toml` file in your project: one role, the **orchestrator**, takes your request and hands tasks to the other roles, the **workers**, with `dot-agent-deck delegate`; each worker reports back with `dot-agent-deck work-done`. You talk to the orchestrator, and it runs the team. To start one, open **New agent** in the desktop app or press `Ctrl+n` in the TUI, pick the project directory, and choose the `Orch: <name>` mode.

Both clients start and show orchestrations: the desktop app shows one as an **ORCHESTRATION** group on its Dashboard, and the TUI opens it as an orchestration tab. The orchestration keeps running in the daemon when you close the desktop app or detach the TUI, and the workers' reports are in the orchestrator's pane when you come back. A video walkthrough of a coder → reviewer + auditor → release pipeline is at <https://youtu.be/ZIWWDDu02Ik>.

Related pages:

- [Orchestration configuration](orchestration-config.md): every key in `.dot-agent-deck.toml`, `validate`, the role library, example teams, `extends` and `default`.
- [Delegation and messages](orchestration-delegation.md): `delegate`, `work-done` and the other commands the roles run, announcements and pooled jobs, and messaging an orchestrator from outside with `dot-agent-deck inbox send`.
- [Message delivery](orchestration-delivery.md): what an agent's card says while a message waits, which agents wake on their own, the doorbell and how to turn it off.

## Set up a three-role orchestration

This task creates an orchestrator, a `coder` and a `reviewer` for one project, starts them, and hands them a first request.

Before you start:

- `dot-agent-deck` is installed and `dot-agent-deck --version` prints a version. See [Installation](installation.md).
- The agent CLI each role runs is installed and signed in. The example uses `claude` (Claude Code). The other agents the deck recognises are `opencode`, `pi`, `codex`, `devin` and `agy` (Antigravity; see [Agent Hooks → Antigravity CLI](agent-hooks.md#antigravity-cli)).
- The agent's hooks are installed, so role cards show live status. See [Getting Started](getting-started.md).

### 1. Write `.dot-agent-deck.toml`

Create `.dot-agent-deck.toml` in the project's root directory, the directory you will open the orchestration in:

```toml
[[orchestrations]]
name = "team"

[[orchestrations.roles]]
name = "orchestrator"
command = "claude"
start = true
prompt_template = """
You coordinate the team. You never write or review code yourself; you delegate.

Workflow:
1. Delegate implementation to coder.
2. When coder reports done, delegate a review of the change to reviewer.
3. If reviewer reports blocking issues, re-delegate to coder with the exact findings.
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

The example works in any directory. In a Git repository (`git rev-parse --is-inside-work-tree` prints `true`), the coder also commits each change, which gives the reviewer a commit to read; outside one it leaves the changes in the working tree.

`dot-agent-deck init` writes a two-role starter file with the same shape if you prefer to start from it; it refuses to overwrite an existing `.dot-agent-deck.toml`. Every key is described in the [configuration reference](orchestration-config.md#configuration-reference).

**Check:** run `dot-agent-deck validate` in the same directory. It prints `Config is valid.` and exits 0. Anything it prints instead is described under [Validate your config](orchestration-config.md#validate-your-config).

### 2. Let the roles write files and run the deck's commands

The orchestrator and the workers hand tasks and reports to each other through files under `.dot-agent-deck/` and through the `dot-agent-deck delegate`, `work-done` and `ack` commands. A role whose agent must ask permission for each of those stops at an approval prompt, and an unattended pane waits there indefinitely. If you launch a role with a restricted tool allowlist, see [Context handoff and permissions](#context-handoff-and-permissions) before continuing. A plain `claude` command, as in the example, asks you to approve these steps in its pane the first time.

### 3. Start the orchestration

**Desktop:**

1. Open **New agent** from the Dashboard (or press `Ctrl+N` / `⌘N`) and choose the daemon.
2. Browse to the project directory (it is tagged **project**) and press **Use this directory**.
3. Under **Mode**, pick the `Orch: team` chip. There is no **Command** field: each role runs its own `command`.
4. Optionally type a **Name** for the run, then press **Activate orchestration**.

The Dashboard shows an **ORCHESTRATION** group with a numbered row per role and an **ORCHESTRATOR** badge on the orchestrator. Click a row to open that role's terminal. The group carries the orchestration's name and a **Close** button. See [Desktop app → Dashboard](desktop/dashboard.md) and [New agent](desktop/new-agent.md).

**TUI:**

1. Run `dot-agent-deck`.
2. Press `Ctrl+n` to open the New Agent form.
3. Use `Enter` to step into directories and `Space` to select the project directory.
4. On the **Mode** field, press `Left`/`Right` (or `h`/`l`) until it shows `Orch: team`. The Command field disappears: each role runs its own `command`.
5. Press `Enter`.

A new tab named after the orchestration opens beside **Dashboard**, with one pane per role. The role cards are stacked in the left sidebar, the orchestrator's card carries an **ORCHESTRATOR** badge, and the orchestrator's pane is focused.

The first time you start an orchestration, and again after its roles' commands, descriptions or prompts change, both clients show **Review project commands** before anything starts: read what each role will run and be told, then press **Approve and start** in the desktop app or `a` in the TUI. Schedules and dispatched units can start it only after you have approved it. See [Approving Project Commands](project-trust.md).

**Check:** run `dot-agent-deck daemon status`. It prints one row per agent with the columns `PANE AGENT ROLE STATUS TOOL INBOX WAKE LABEL CWD`. The three roles appear with ROLE `orchestrator (orchestrator)`, `coder` and `reviewer`, and CWD is the project directory. `(orchestrator)` marks the role that may delegate.

### 4. Give the orchestrator a request

Type your request into the orchestrator's pane, for example *"Add input validation to the signup form and have it reviewed."* The orchestrator already knows the roles and how to delegate; the deck gives it that context when the orchestration starts.

**Check each hand-off:**

- When the orchestrator delegates, the `coder` tile (desktop) or card (TUI) shows `✉1 queued` until the coder takes the task, then `✉ delivered`, and its status changes to a working one. The task reaches the coder's pane as a deck message whose `Sent by:` line names the orchestrator; see [Delivery in the desktop app and the TUI](orchestration-delivery.md#delivery-in-the-desktop-app-and-the-tui) for how each agent shows it. In the desktop app, the handoff rail shows `delegated · queued`, then `delivered · working`. A copy of the task is also saved to `.dot-agent-deck/worker-task-coder.md` in the project directory.
- When the coder finishes, it runs `dot-agent-deck work-done` with the task's id. Its report appears in the orchestrator's pane and is saved to `.dot-agent-deck/work-done-coder.md`.
- The orchestrator then delegates to `reviewer`, and the same two signs appear for it.

If a step does not happen, see [When something goes wrong](#when-something-goes-wrong). If a worker stops responding, the deck reports it to the orchestrator; see [Idle Workers & Notifications](idle-workers-and-notifications.md).

## Quick setup

Instead of writing the file yourself, you can ask an agent that is already running in the project to propose one. The desktop app and the TUI do this the same way, and the file the agent writes is used by both.

1. Start an agent on the project directory with **Mode** left on **No mode**: **New agent** in the desktop app ([Desktop app → New agent](desktop/new-agent.md)), `Ctrl+n` in the TUI.
2. Ask that agent to generate the config:
   - **Desktop:** open the agent's pane from the Dashboard and press **Generate config** in its header. With voice on, say **"generate config with"** and the agent's name on the Dashboard, or **"generate config"** in its pane ([Voice Control → Generating a config](desktop/voice-commands.md#generating-a-config)).
   - **TUI:** press `Ctrl+d` to enter command mode, select the agent's card and press `g`, or click **Generate** in the footer.

   A dialog titled **Generate .dot-agent-deck.toml** asks whether to instruct your agent to analyse the project and create one.

   When the project already has a `.dot-agent-deck.toml`, the same control reads **Update**: **Update config** on the agent's row (`Update config with <name>`) and in its pane's header in the desktop app, `[Update g]` in the TUI's footer. Both clients notice within a few seconds when the file appears or goes away. The dialog is then titled **Update .dot-agent-deck.toml** and asks whether to instruct your agent to analyse the project and update the existing config. The key, the voice phrases and the steps are the same; you can also say **"update config"**.

   When the deck can't tell whether the file exists, for example because the project is on a network drive that stopped answering, the control reads **Generate** and the dialog, still titled **Generate .dot-agent-deck.toml**, asks whether to instruct your agent to check the project for `.dot-agent-deck.toml` and create it, or propose updates to it if it already exists.
3. Choose **Yes**. **No** (or `Esc`) closes the dialog and sends nothing.
4. The deck sends the agent a [deck message](orchestration-delivery.md#delivery-in-the-desktop-app-and-the-tui) asking it to analyse the project, pick roles from the [role library](orchestration-config.md#role-library), find the commands that launch agents in this project (devbox scripts, Makefile targets, bare `claude`, `opencode`, `pi`, `codex`, `devin` or `agy`), and propose a config. Both clients say `Config request sent to the agent's inbox.` and bring the agent in front of you: the desktop app opens its pane, and the TUI focuses it. In the desktop app, pressing **No** while the dialog says `Sending…` closes it but does not take the request back, and the app leaves you where you are.
5. Read the proposal in the agent's pane and tell the agent what to change. It writes `.dot-agent-deck.toml` only after you approve. If the file exists when you press **Yes**, whichever word the control showed, the agent reads it first and proposes changes rather than a new file, keeping what you wrote unless you agree to drop it. If `.dot-agent-deck.toml` is a symbolic link, the agent edits the file it points to and keeps the link; if the link points to a missing file, the agent tells you so and writes nothing.
6. Run `dot-agent-deck validate`.

The request reaches the agent the way any deck message does, so every supported agent can take it; [Which agents wake for messages](orchestration-delivery.md#which-agents-wake-for-messages) says when one needs a prompt from you first. Devin, for example, takes it only when you ask it in its pane to run `dot-agent-deck inbox fetch`. If the agent's card or tile says its message is waiting, do what it says.

If it does not work, the desktop app's notice or the TUI's status line says why; the first two messages read the same in both clients:

| Message | What it means | What to do |
|---|---|---|
| `This daemon is too old to generate a config. Upgrade the daemon to use Generate config.` | The daemon running your agents comes from a release without this feature. Nothing was sent. | Upgrade DOT Deck on the daemon's machine and restart the daemon on the new release ([After upgrading](upgrading.md#after-upgrading); for a daemon the desktop app watches, [Desktop app → Daemons](desktop/daemons.md)). Restarting the daemon stops its agents. |
| `Failed to send config prompt: <reason>` | The daemon could not send the request to that agent, for example because the agent exited, another agent replaced it in that pane, or the daemon does not know the agent's directory. Nothing was sent to another agent. `Failed to send config prompt: no answer from the daemon within 15s` means the request may or may not have arrived. | Fix what the reason names, or start a new agent on the project directory and try again. After `no answer from the daemon within 15s`, look in the agent's pane before asking again. |
| `No active agent to send prompt to.` (TUI) · `That agent has no pane the daemon can send the request to, so nothing was sent.` (desktop) | The agent you chose has no running pane. | Select an agent that is running in the project, or start one. |

## Configuration reference

Moved: see [Orchestration configuration](orchestration-config.md#configuration-reference).

### Declaring the agent behind a launcher command

Moved: add an `agent = "<name>"` line to the role; see [Orchestration configuration → Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command).

### Validate your config

Moved: run `dot-agent-deck validate`; see [Orchestration configuration → Validate your config](orchestration-config.md#validate-your-config).

## Working in an orchestration

### Navigating the orchestration tab

*The TUI's orchestration tab. In the desktop app, open a role's terminal by clicking its row in the ORCHESTRATION group.*

The pane column shows the focused role's pane at full height. These keys work in command mode; press `Ctrl+d` first if you are typing in a role pane:

| Key | Action |
|---|---|
| `Left` / `Right` (or `h` / `l`) | Previous / next tab |
| `1`–`9` | Focus role card N and its pane |
| `Ctrl+l` | Toggle the sidebar width between 34% and 25% of the frame (one setting for every orchestration tab) |
| `Ctrl+z` | Zoom the focused pane to the whole frame; press again to return |
| `Ctrl+w` | Close the orchestration tab, which stops every role, after a confirmation |

`Ctrl+PageDown` / `Ctrl+PageUp` switch tabs from anywhere, including while typing in a role pane. The keys can be remapped; see [Keyboard Shortcuts](keyboard-shortcuts.md).

The sidebar shows each role's status live. A **background** orchestration tab's label takes the colour of its most urgent role: Error (red), then Needs Input (magenta), then Working (green), then Thinking (blue). A tab whose roles are all idle keeps the ordinary tab colour.

### Zooming the focused pane

`Ctrl+z` in command mode shows the focused role's pane over the whole frame, and pressing it again restores the previous view. Every agent keeps running while you are zoomed, and reports and statuses carry on, but the sidebar is hidden, so you do not see a worker that starts waiting for you while the border shows `[Z]`. See [Keyboard Shortcuts](keyboard-shortcuts.md#ctrlz-zooms-the-focused-agent-pane).

### Prompt suggestions are off in workers

Claude Code suggests your next prompt after each turn, and each suggestion costs a model request. A worker takes its tasks from the orchestrator rather than from you, so the deck starts Claude Code workers with suggestions off. You can still type into a worker; you just get no suggestion there. The orchestrator keeps them, as you configured Claude Code. See [Configuration](configuration-environment.md#set-by-the-deck).

### Closing an orchestration

**Desktop:** the group's **Close** button, after a confirmation that lists the roles (**Close all N roles**), or **Close orchestration** in any role's own close confirmation, which also offers **Close agent** to close only that role. **TUI:** `Ctrl+w` on the orchestration tab, after a confirmation. Either stops every role's agent.

### Restarting and spawning worker panes

The orchestrator brings workers back, or adds roles, from its own pane. You can ask it to, or it does so itself when it sees the need:

- **`dot-agent-deck pane restart <role>`** replaces the worker's agent with a fresh one and drops the task it owed. Without `--force` it restarts only a worker whose agent has exited (crashed or finished). A worker that is running but hung is refused with `has not crashed; pass --force to restart a healthy pane`: look at its pane, and if it is stuck run `dot-agent-deck pane restart <role> --force`. If you want force-restarts to stay your decision, say so in the orchestrator's `prompt_template`.
- **`dot-agent-deck pane spawn <role>`** starts a role that is in `.dot-agent-deck.toml` but not running in this orchestration: one you added to the file after the orchestration started, or one whose pane was closed. It is refused for a role that is already running (to run two of a kind, add a second role such as `reviewer2`) and for the orchestrator role. A role you renamed is reachable under its new name only after you start the orchestration again.

Both commands run only in the orchestrator's pane, and are refused when the orchestration's roles changed since you approved them, until you approve the change in **Review project commands** ([Approving Project Commands](project-trust.md#work-that-starts-an-orchestration-on-its-own)). They behave the same whether you watch in the desktop app or the TUI. Their refusals are listed under [When something goes wrong](#when-something-goes-wrong); the full command table is in [Delegation and messages → Commands](orchestration-delegation.md#commands).

### When the orchestrator's conversation is compacted or cleared

A long session compacts the orchestrator's conversation into a summary, and `/clear` empties it. So that the orchestrator keeps coordinating instead of starting to do the work itself, each time this happens the deck sends it its role again: its `prompt_template`, the workers and how to delegate, and its task if it was given one, with an instruction to carry on coordinating and delegate the next step. The message arrives after the summary; you do nothing, and nothing is shown for it.

Who sends it depends on how the orchestration was started, not on which client you are watching:

- **Started from the desktop app, by `dot-agent-deck dispatch`, or by a schedule:** the deck sends it, whether or not a client is attached, with the instructions the orchestration was started with; a later change to `.dot-agent-deck.toml` reaches the orchestrator only when you start the orchestration again.
- **Opened in the TUI with `Ctrl+n`:** the TUI sends it while a TUI is attached, from the configuration as you approved it ([Approving Project Commands](project-trust.md#an-orchestrators-instructions-after-compaction-or-clear)). When no TUI is attached, nothing is sent.

| Orchestrator | After a compaction | After `/clear` |
|---|---|---|
| Claude Code | yes | yes |
| Codex | yes | no |
| OpenCode | yes | no |
| Pi | no | no |
| Devin | no | no |

A Pi orchestrator is given its role when it starts, not again. Where the table says no, remind the orchestrator yourself: type `Read .dot-agent-deck/orchestrator-context-<id>.md again and carry on coordinating`, naming the newest `orchestrator-context-*.md` in the orchestration's `.dot-agent-deck/` directory. Whether the orchestrator follows its role is up to the model; if it still does work itself, say so in its pane. The orchestrator `prompt_template` that [Quick setup](#quick-setup) writes opens with what the orchestrator may and may not do itself, which helps.

## Context handoff and permissions

A worker is not given your conversation with the orchestrator, nor other workers' results. A `clear = true` worker starts each task fresh, so the task text plus its `prompt_template` is everything it is told; a `clear = false` worker also keeps its own earlier tasks and conversation. Workers usually share the project directory, so a file another worker wrote there is readable when the task points to it. Use the orchestrator's `prompt_template` to say how to delegate well: which files to reference, how to summarise earlier findings when chaining workers, what to include when retrying.

A reliable pattern is to give the orchestrator a tracking file (a spec, a PRD, a checklist) and tell it to keep it updated. Workers can be pointed at it, and an orchestrator whose context was compacted or restarted can read it to resume.

The roles hand over tasks and reports by writing files and running the deck's commands. For roles launched with a restricted tool allowlist:

- **Allow writing files.** A role launched with `claude --allowedTools Bash Read`, for example, stops at an approval prompt each time it writes a task or report. Add the file-writing tool: `--allowedTools Bash Read Write`.
- **Match the full path.** The deck tells agents to run its commands by their full path, such as `/home/you/.local/bin/dot-agent-deck work-done …`. A rule written against the bare command text, such as the Claude Code allow rule `Bash(dot-agent-deck work-done:*)`, does not match. Write the rule against the path shown in the agent's pane.
- **Allow `ack` wherever you allow `work-done`.** An allowlist that names `Bash(/home/you/.local/bin/dot-agent-deck work-done:*)` also needs `Bash(/home/you/.local/bin/dot-agent-deck ack:*)`, or the worker stops at an approval prompt at the start of every task. The orchestrator needs `delegate` (and `pane` if it should restart workers) allowed the same way.

## Files the deck writes

The deck keeps its hand-off files in `.dot-agent-deck/` inside the orchestration's directory (for a worker in another directory, inside that worker's directory). In a git repository, `dot-agent-deck init` and writing an orchestrator context add `.dot-agent-deck/` to `.git/info/exclude`, if it is not already there, so git does not pick the files up; `.gitignore` is not edited. A file git already tracks stays tracked.

| File | Written when | Contents |
|---|---|---|
| `orchestrator-context-<id>.md` | when an orchestration starts, and again each time the orchestrator's conversation is compacted or cleared ([When the orchestrator's conversation is compacted or cleared](#when-the-orchestrators-conversation-is-compacted-or-cleared)) | What the orchestrator is told: its `prompt_template`, the available workers, how to delegate, and its task if it was given one. |
| `worker-task-<role>.md` | each delegation | The task for that role, overwritten by the next one. |
| `work-done-<role>.md` | each `work-done` for a delegated task | The worker's last report. |
| `inbox-message-*.md` | when a message is too long to hand over whole | The full text of a long message; the agent receives an excerpt naming the file. |
| other `*.md` files | when an agent writes them | Longer context an orchestrator passes by file. |

Clean-up:

- When it writes an orchestrator context, the deck deletes `.md` files in this directory that were last modified more than 14 days ago, except the `inbox-message-*.md` copies, saved dispatch tasks (`dispatch-task-*.md`), hand-off briefs (`handoff-*.md`) and files whose name starts with a dot. `DOT_AGENT_DECK_COORDINATION_RETENTION_DAYS` changes the number of days, and `0` turns this clean-up off. Do not keep your own files there.
- It also deletes an `orchestrator-context.md` there, whatever its age, even with the clean-up off. That file is no longer written or read, so a role command or prompt that reads it gets an old brief, or nothing; each orchestrator's context is the `orchestrator-context-<id>.md` its first message names.
- A long message's file stays while the message waits to be received. A delegated task's file stays until the worker reports `work-done`, a newer task replaces it, or the worker exits. After that, and for any other message once it has been received or dropped, the file is kept for about a day. When many pile up, the deck removes the oldest sooner, but not within an hour of the message being received or the task ending. A restart keeps counting from when the message was received; a file still kept for a waiting message or an unfinished task when the deck stopped is kept for about a day from the restart. The schedule is the same in the desktop app and the TUI. Copy anything you want to keep into your own project files.

## More than one orchestration

A project can define several `[[orchestrations]]` blocks, for different kinds of work or to run the same team on different providers. When you start one yourself, the desktop app's **Mode** chips and the TUI's Mode field list them all.

### Sharing a workflow with `extends`

Moved: see [Orchestration configuration → Sharing a workflow with `extends`](orchestration-config.md#sharing-a-workflow-with-extends).

### Which orchestration a schedule opens

Moved: set `default = true` on one orchestration; see [Orchestration configuration → Which orchestration a schedule opens](orchestration-config.md#which-orchestration-a-schedule-opens).

### Running several at the same time

Orchestrations in **different directories** run side by side. Tasks and reports stay within their own orchestration, even when two orchestrations have the same `name`.

For parallel work on the same project, give each orchestration its own git worktree:

```bash
git worktree add ../myproject-feature-x -b feature-x
```

Then start the orchestration in `../myproject-feature-x`. A [dispatcher](dispatcher-mode.md) does this for you.

Two orchestrations in the **same directory** still route tasks to the right workers, but they share the task and report files (`worker-task-<role>.md` and `work-done-<role>.md` are named by role only, so two `coder` roles overwrite each other's) and the working tree. The TUI's New Agent form warns before you start one:

```
  ! This directory already runs an orchestration.
    Both share .dot-agent-deck/*-{role}.md files
    and one working tree; /worktree-prd isolates.
```

`Enter` starts it anyway. The desktop app's **New agent** shows a similar warning, and **Activate orchestration** still starts the run.

## Delegation and message delivery

How the orchestrator and the workers hand tasks and reports to each other is on [Delegation and messages](orchestration-delegation.md), and how a message reaches each agent is on [Message delivery](orchestration-delivery.md). These sections moved there:

### Commands

Moved: see [Delegation and messages → Commands](orchestration-delegation.md#commands).

### One task per worker at a time

Moved: see [Delegation and messages → One task per worker at a time](orchestration-delegation.md#one-task-per-worker-at-a-time).

### What `clear` does to delivery

Moved: see [Delegation and messages → What `clear` does to delivery](orchestration-delegation.md#what-clear-does-to-delivery).

### Announcements and pooled jobs

Moved: see [Delegation and messages → Announcements and pooled jobs](orchestration-delegation.md#announcements-and-pooled-jobs).

### Messaging an orchestrator from outside

Moved: an agent outside the team runs `dot-agent-deck inbox send --folder <project folder>`; see [Delegation and messages → Messaging an orchestrator from outside](orchestration-delegation.md#messaging-an-orchestrator-from-outside).

### Delivery in the TUI and desktop app

Moved: see [Message delivery → Delivery in the desktop app and the TUI](orchestration-delivery.md#delivery-in-the-desktop-app-and-the-tui).

### Which agents wake for messages

Moved: see [Message delivery → Which agents wake for messages](orchestration-delivery.md#which-agents-wake-for-messages).

### A deck prompt waits while you have an unsent draft

Moved: see [Message delivery → A deck prompt waits while you have an unsent draft](orchestration-delivery.md#a-deck-prompt-waits-while-you-have-an-unsent-draft).

### How the deck checks Claude Code's input box

Moved: see [Message delivery → How the deck checks Claude Code's input box](orchestration-delivery.md#how-the-deck-checks-claude-codes-input-box).

### How the deck checks Codex's input box

Moved: see [Message delivery → How the deck checks Codex's input box](orchestration-delivery.md#how-the-deck-checks-codexs-input-box).

### Turn the doorbell off for an agent

Moved: run `dot-agent-deck config set doorbell.<claude|codex|antigravity> false`; see [Message delivery → Turn the doorbell off for an agent](orchestration-delivery.md#turn-the-doorbell-off-for-an-agent).

### Inspect delivery

Moved: see [Message delivery → Inspect delivery](orchestration-delivery.md#inspect-delivery).

### Setting the delivery variables

Moved: see [Message delivery → Setting the delivery variables](orchestration-delivery.md#setting-the-delivery-variables).

## When something goes wrong

General problems (hooks, spawning agents, remotes) are in [Troubleshooting](troubleshooting.md). The daemon log, which several entries below point to, is described in [Enabling debug logs](troubleshooting.md#enabling-debug-logs).

### `DOT_AGENT_DECK_PANE_ID environment variable not set`

`delegate`, `work-done`, `dispatch` or `pane` was run outside a pane the deck started, for example in your own terminal. Run them from a role pane.

### `… is the <role> role, not this orchestration's orchestrator, so it may not delegate`

Only the orchestrator can run `delegate`, `pane restart` and `pane spawn`. Check that exactly one role has `start = true` (`dot-agent-deck validate`). A file without one makes the role named `orchestrator`, or else the first role, the orchestrator, which may not be the one you meant.

### `the daemon holds no orchestration role for pane …`

The pane is not part of a running orchestration in the daemon. If the orchestration was running earlier, see [An orchestration stops being able to delegate](troubleshooting-orchestration.md#an-orchestration-stops-being-able-to-delegate-the-daemon-holds-no-orchestration-role-for-pane-).

### `delegate` says "reached no worker for role(s)"

- The `--to` value must match a role `name` exactly, including case.
- A role renamed in the file after the orchestration started keeps its old name until the orchestration is started again.
- A role added after the orchestration started, or whose pane was closed, is not running: have the orchestrator run `dot-agent-deck pane spawn <role>`.
- A worker that crashed or quit on its own is not running either, unless its role has `clear = true`, which starts a fresh worker for every task: have the orchestrator run `dot-agent-deck pane restart <role>`, then delegate again.
- The orchestrator cannot delegate to itself.
- Delegation does not cross orchestrations: the worker must be in the same orchestration as the orchestrator.

### `delegate` says "this delegate was NOT sent: every worker it reached still owes a work-done"

The worker has not reported its earlier task. See [One task per worker at a time](orchestration-delegation.md#one-task-per-worker-at-a-time). If you believe it did report, look for its `work-done` in its pane: a refused one (for example over a [capability token](troubleshooting-orchestration.md#work-done-dispatch-or-delegate-fails-with-refused--hook-capability-token)) never reached the deck.

### The worker received the task line but never started

Check the inbox badge and run `dot-agent-deck daemon status`. If the message stays queued, see [An agent shows the doorbell instead of waking](troubleshooting-messages.md#an-agent-shows-the-doorbell-instead-of-waking). If the card says `not delivered`, see [A message says not delivered](troubleshooting-messages.md#a-message-says-not-delivered). A delivered task whose agent does no work needs its pane inspected; receipt does not mean completion.

### A worker stops at an approval prompt at the start of every task

Its allowlist does not permit `ack`, writing files, or `work-done` by its full path. See [Context handoff and permissions](#context-handoff-and-permissions).

### A role card reads "No agent", or a Codex role stays blank until its first task

The role's `command` starts the agent through a launcher. Add an [`agent`](orchestration-config.md#declaring-the-agent-behind-a-launcher-command) line. If there already is one, check its spelling; `dot-agent-deck validate` names an unknown value.

### A role card says "Exited"

The role's command ended on its own, often at once because it could not start the agent: a launcher that fails in that directory, a binary missing from the `PATH` the daemon was started with, or an agent that exits while loading. The desktop app's dashboard row and the TUI card both name the role, say **Exited** and why, such as `its command exited (code 1)`, and show the last lines its pane printed under **Last output**.

- **Desktop:** the row has no terminal to open, and the dashboard's filter leaves exited rows out until you press **Show all**. In the **Cards** view, the role's **Stopped** card shows **Exited**, the reason and the last lines, cut short; click it to see them in full. An orchestration whose roles have all exited keeps its group but has no **Close** button: close it from the TUI, with the tab's `[×]` or `Ctrl+W` on its tab in command mode ([Closing Agents](closing-agents.md)).
- **TUI:** selecting the card puts the reason on the status line, for example `reviewer exited: its command exited (code 1)`, and keeps the card.

Run the role's `command` yourself in the orchestration's directory to see the whole error, and fix it. Then have the orchestrator run `dot-agent-deck pane restart <role>` for a worker, or close the orchestration and start it again; starting the role again runs the same command, so it fails the same way until the command is fixed.

### A delegated worker never came up

A `clear = true` worker was restarted for a new task and the new agent did not come up, so the task was not delivered and no `work-done` will come for it. The orchestrator's pane gets one of:

- `⚠ delegated worker respawn failed (dot-agent-deck daemon report)`: the new agent could not be started at all.
- `⚠ delegated worker never came up (dot-agent-deck daemon report)`: the new agent started, then exited before it took the task.

The report names the worker's pane; the daemon log names the role and, for a failed start, the error. The usual cause is the role's `command`: a launcher that fails in that directory, a binary that is not on the `PATH` the daemon was started with, or an agent that exits immediately. Look at the worker's pane for what the agent printed, and run the role's `command` yourself in the worker's directory. Re-delegating to the role runs the same command, so it fails the same way until the command is fixed.

### `pane restart` says "has not crashed; pass --force to restart a healthy pane"

Without `--force`, `pane restart` restarts only a worker whose agent has exited; a running but hung agent is refused the same way. Look at the worker's pane; if it is stuck, run `dot-agent-deck pane restart <role> --force`. The orchestrator can use `--force` when it sees this message; if you want force-restarts to stay your decision, say so in its `prompt_template`. See [Restarting and spawning worker panes](#restarting-and-spawning-worker-panes).

### `pane restart` says the worker's working directory "is not a directory"

The directory the worker runs in has been deleted, or a file now has its path. Nothing was restarted and the running worker was left as it was. Put the directory back, or close the orchestration and start it again from a directory that exists.

### `pane restart` says the prepared working directory "was replaced"

The role was started from the desktop app's New agent dialog or Runs screen, and the directory at its path is no longer the one that launch checked: the project was moved away and another directory put in its place. Nothing was restarted and the running worker was left as it was. Move the original directory back, or start the orchestration again from the desktop app.

### `pane spawn` says the role "is already running in this orchestration"

`pane spawn` starts a role that has no pane; it does not start a second copy. To run two workers of the same kind, give the second its own role name in `.dot-agent-deck.toml` (for example `reviewer2`) and spawn that.

### The orchestrator receives no report

Reports wait in the orchestrator's inbox and appear in its pane when taken. If that agent exits, its pending messages are not transferred to a replacement; a delegated report is also saved to `.dot-agent-deck/work-done-<role>.md`. If the daemon log shows `failed to write work-done summary`, that file is from an earlier task; the orchestrator then receives the report inline, on one line, without its Markdown formatting.

An orchestrator that runs `work-done` without `--done` reports to nobody; it should delegate the work to a role instead.

### The orchestrator is told a report was "unsolicited"

Current releases no longer label a report that way. A `work-done` without `--task-id` reaches the orchestrator as `Worker <role> sent a note. This report names no task, so the deck marked no task complete …`, `.dot-agent-deck/work-done-<role>.md` is not updated, and the worker sees `Sent to the orchestrator as a note that completes no task. …`. If it finished a delegated task, have it run `work-done` again with the `--task-id` from its task.

A `work-done --task-id` the deck cannot match is refused and delivers nothing: a task it does not know or no longer remembers, one delegated to another worker, one replaced by `delegate --supersede` or cancelled by `pane restart`, or one that ended because its worker exited. [`work-done` is refused, pending or unconfirmed](troubleshooting-orchestration.md#work-done-is-refused-pending-or-unconfirmed) lists each message and what to do.

### The report went to a different file than `work-done-<role>.md`

A file the deck did not write was already at `.dot-agent-deck/work-done-<role>.md`, usually because the worker saved its own report there. The deck leaves that file as it is and saves the report to a new file in the same `.dot-agent-deck` directory. The orchestrator's pane, in the desktop app and in the TUI alike, is told where the report is and that the existing file was left alone, since it may hold more of the worker's report. To avoid this, have workers save their reports under another name; the reporting instructions the deck gives them already suggest one.

### The orchestrator does not know its workers, or a dispatched orchestration is refused

The orchestrator learns its roles and how to delegate from a context file the deck writes into `.dot-agent-deck/`. The deck will not write it into a `.dot-agent-deck` that is a symlink, or that grants write access to group or other and cannot be fixed with `chmod`. A dispatched orchestration is then not started, and the dispatcher is told why: the reason names the symlink, or the directory's mode and `chmod go-w`. An orchestration started from the TUI still opens, but its orchestrator is not given that context. Replace a symlinked `.dot-agent-deck` with a real directory in the project, or run `chmod go-w .dot-agent-deck`, then start the orchestration again.

### A `prompt_template` change has no effect

Changes apply to the next task. Check that the file is in the orchestration's directory, that the key is spelled `prompt_template` (unknown keys are ignored silently), and that the role's `name` matches the `--to` value exactly.

## See also

- [Orchestration configuration](orchestration-config.md): every key, validation, the role library and example teams
- [Delegation and messages](orchestration-delegation.md): the commands roles run and how teams receive messages from outside
- [Message delivery](orchestration-delivery.md): inbox badges, waking agents, the doorbell
- [Idle Workers & Notifications](idle-workers-and-notifications.md): what the deck reports to the orchestrator about stuck workers
- [Dispatcher Mode](dispatcher-mode.md): start an agent or a whole orchestration in an isolated copy of the repository
- [Schedules](scheduled-tasks.md): start an orchestration on a timer
- [Configuration](configuration.md): the rest of `.dot-agent-deck.toml`, global settings and environment variables
- [Keyboard Shortcuts](keyboard-shortcuts.md): every TUI key

## Sections that moved to other pages

These headings moved to other pages; each keeps a pointer here so older links still land.

### Where the file is read from

Moved to [Orchestration configuration](orchestration-config.md#where-the-file-is-read-from).

### Top-level keys

Moved to [Orchestration configuration](orchestration-config.md#top-level-keys).

### `[[orchestrations]]`

Moved: see [`[[orchestrations]]`](orchestration-config.md#orchestrations) in Orchestration configuration.

### `[[orchestrations.roles]]`

Moved: see [`[[orchestrations.roles]]`](orchestration-config.md#orchestrationsroles) in Orchestration configuration.

### Role library

Moved to [Orchestration configuration](orchestration-config.md#role-library).

### Example orchestrations

Moved to [Orchestration configuration](orchestration-config.md#example-orchestrations).

### Code review pipeline

Moved to [Orchestration configuration](orchestration-config.md#code-review-pipeline).

### TDD cycle

Moved to [Orchestration configuration](orchestration-config.md#tdd-cycle).

### How delegation works

Moved to [Delegation and messages](orchestration-delegation.md#how-delegation-works).

### Adding to a task in progress

Moved to [Delegation and messages](orchestration-delegation.md#adding-to-a-task-in-progress).

### A lost task is re-sent into the same worker

Moved to [Delivery in the desktop app and the TUI](orchestration-delivery.md#delivery-in-the-desktop-app-and-the-tui) in Message delivery.

### Find the orchestrator

Moved to [Delegation and messages](orchestration-delegation.md#find-the-orchestrator).

### Send a message

Moved to [Delegation and messages](orchestration-delegation.md#send-a-message).

### What the orchestrator sees

Moved to [Delegation and messages](orchestration-delegation.md#what-the-orchestrator-sees).

### When it is refused

Moved to [Delegation and messages](orchestration-delegation.md#when-it-is-refused).
