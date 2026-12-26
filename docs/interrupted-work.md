# Interrupted Work

When the daemon of DOT Deck (`dot-agent-deck`) restarts, the agents it was running stop, and as soon as it runs again it brings back the ones it can: an agent it can restore with its conversation, such as Claude Code, comes back in it and waits for you, and one it cannot starts over in its folder. Everything else stays in **Interrupted work** with its branch, worktree and reports: open it from the banner on the desktop app's dashboard, press `I` in the TUI, or run `dot-agent-deck interrupted list`, then restore an agent, reclaim a worktree or read reports nobody received.

The desktop app, the TUI and the `dot-agent-deck interrupted` command show the same list with the same words. Bringing a listed agent back by hand is on [Restore an Agent](interrupted-work-restore.md).

## What comes back on its own

Every restart counts: a crash, `dot-agent-deck daemon stop` or the TUI's **Stop**, `daemon restart`, an upgrade, or **Replace daemon** in the desktop app. When the daemon starts again it brings back each agent that ran (your own agents, dispatched units and orchestration roles, except [on-demand workers](orchestration-on-demand.md#after-compaction-and-after-a-restart) that were idle), oldest first, whether or not a client is open:

- **Back with its conversation, waiting for you.** An agent that can be restored with its conversation ([Which agents can be restored](interrupted-work-restore.md#which-agents-can-be-restored)) comes back as **Restore only** brings it back: told that the deck restarted and asked to do nothing until you tell it to continue.
- **Started over without its conversation.** An agent the deck cannot restore that way, such as Devin, is started again in its folder with its command, as a new agent, when that command is the agent's program by itself. The deck sends it nothing, not even a dispatched unit's saved task: read the branch, then use [Send saved task](#send-saved-task) or tell it what to do.
- **Not brought back.** Everything else stays listed for you to restore, reclaim or dismiss: an on-demand worker that was idle, a plain shell pane (even one you ran an agent in), an agent that had not reported its conversation yet, an agent whose earlier restore failed, an agent whose command gives it a task, an agent [warned while it ran](interrupted-work-restore.md#warned-while-it-runs), and an agent a check refused, for example because its folder moved ([When an agent is not restored](interrupted-work-restore.md#when-an-agent-is-not-restored)).

A brought-back agent appears under the same name, as a row on the desktop dashboard and a card in the TUI, and waits for you. The deck judges "gives it a task" from the agent's command and options, so it does not see a task that a script of yours adds, a pipe sends, or that reaches an agent started by its full path.

**Close an agent to keep it from coming back.** A closed agent is finished, not interrupted. Stopping the deck on purpose still brings its agents back on the next start.

### Teams after a restart

An orchestration comes back as a team (an [on-demand](orchestration-on-demand.md#after-compaction-and-after-a-restart) one without the workers that were idle), each role in its seat (the orchestration's group on the desktop dashboard, its tab in the TUI), and a dispatched unit's agents come back the same way. Each member waits for you, and the deck re-sends no task or report.

- **Reports still reach the right agent.** A worker still reports to its orchestrator, and a unit to the agent that dispatched it, once that agent is back. A task keeps its id, and a unit keeps its id and name, whether or not it had reported, so its dispatcher can still follow it up with `inbox send --unit` and `dot-agent-deck close` still finds it, and no agent but its dispatcher can close it. A report sent while its recipient is not back yet is kept and listed in Interrupted work.
- **Each member restored with its conversation is told who it is now**: its pane, role and orchestration, who it reports to, and which task or unit is still open. A restored orchestrator is told which tasks it is still waiting for.
- **A `clear = true` worker** comes back with its conversation when it was mid-task, and starts over when it was between tasks, also while the team's branch has an open pull request.
- **Reports nobody read are counted, not delivered.** The restored agent is told how many were kept; each stays listed with the work that sent it ([Reports nobody received](#reports-nobody-received)).
- A member whose agent cannot be restored with its conversation starts over in its seat.

### What you see after the restart

Both clients show a notice with the same words, in the corner of the desktop app and above the footer in the TUI:

> The deck restarted. Back with their conversations, waiting for you: coder, api-fix. Started over without their conversations: reviewer. reviewer: The agent cannot be restored with its conversation yet. Not brought back: docs-writer — see Interrupted work. docs-writer: The deck tried to restore the agent's conversation and could not.

While agents are still coming back it reads `Bringing agents back after the restart…`. It says how many interrupted items are left, and for a started-over unit whose task was not sent, `Its saved task was not sent.` In the TUI, `a` shows all of it. From a shell, `interrupted list` prints the same words above the list for the running daemon's last restart, with the `dot-agent-deck send-saved-task <agent-id>` command for any unsent task.

**Close the notice** with `×` in the desktop app or `c` in the TUI. It then stays closed for that restart, in both clients and when you start either again; the next restart shows a notice of its own. Left open, it comes back when you start the client again. An agent you restore, start over, dismiss or reclaim is no longer named under `Not brought back`, and the notice goes by itself when it has nobody left to name. With an older daemon, closing it lasts until you start that client again.

Starting the same command in the same folder while the deck is bringing it back is refused with `The deck is bringing this agent back after its restart.`

While an agent the deck brought back runs, starting the same command in the same folder is refused until five minutes after the deck brought its agents back.

**When the TUI starts again**, it restores your last session's panes except agents the deck brought back or listed (plain shells still start), and does not reopen a saved orchestration tab whose team the deck brought back or lists. A saved agent already back is refused with `This agent is already back after the deck restarted.`; one that is or may be listed, with `The deck did not start this agent from the saved workspace, because it is or may be listed in Interrupted work. …`. Start any missing pane yourself. The desktop app saves no workspace.

### Send saved task

A dispatched unit the deck started over was not sent its saved task. Once you have read its branch, send it. In a dispatched team, the lead gets it, with its role and team:

- **Desktop app**: **Send saved task** on the agent's row, or `T` on the dashboard when exactly one agent has a task waiting. The row then says `Saved task sent.`
- **TUI**: select the card and press `T` (`send_saved_task` in [`keybindings.toml`](keyboard-shortcuts.md#actions-and-defaults)).
- **From a shell**: `dot-agent-deck send-saved-task <agent-id>`, with the id `dot-agent-deck daemon status` prints. Exit 0 sent, 1 refused or failed, 2 the daemon cannot send saved tasks, 3 no daemon running.

The task is sent once, and offered until the agent exits or the daemon restarts again; after that the unit is listed again, or the restart offers its task again, however often the deck restarts. If the deck could not send it, give the agent the `dispatch-task-*.md` file in the worktree's `.dot-agent-deck` folder yourself.

### When nothing comes back on its own

| The deck brings nothing back, or leaves an agent listed, when… | What to do |
|---|---|
| The daemon stopped unexpectedly within five minutes of bringing agents back: `The deck stopped unexpectedly soon after it last restored agents, …` | Look at the listed agents before restoring them by hand. |
| The computer restarted since the agent ran: `The computer restarted since this agent ran, so the deck did not bring it back.` | Restore the ones you want by hand. |
| The agent's command gives it a task, such as `claude "fix the login tests"`, `claude -p …`, `codex exec …` or `opencode run "…"`. For an agent whose options the deck does not know, such as Devin, any argument counts. | Restore it yourself if you want it to run again. |
| The deck cannot tell whether the agent's old process is gone. | Start it over yourself once it has stopped. |
| On Windows, another account on the computer can change the agent's folder or a folder above it. The listed agent names the folder and the account: `… can be changed by …, so the deck did not bring this agent back on its own.` A folder you make directly in `C:\` or `D:\`, and every folder inside it, is open to other accounts like that by default; folders in your user profile are not. | Restore it yourself, or first close the folder to other accounts: in its **Properties**, under **Security** and **Advanced**, disable inheritance and remove that account. After that, the deck no longer holds agents back because of that folder. |
| On Windows, the folder is on a FAT or exFAT disk: `The disk of … keeps no file permissions …` | Restore it yourself, or move the project to an NTFS disk. An agent of a team needs the move. |
| On Windows, the folder is on the network, also under a drive letter | Start the agent yourself, or move the project to a disk of the computer. |
| On Windows, the deck runs as administrator and the agent did not: `The deck runs as administrator, and as far as it knows this agent did not, so the deck does not bring it back on its own: it would run as administrator too.` | Restore it from a deck started without administrator rights, or restore it here only if you want it to run as administrator too. |
| `config.toml` exists but cannot be read: `The deck could not read its config file, …` | Fix the file, or set `DOT_AGENT_DECK_AUTO_RESTORE`. |
| `The deck could not read its record of earlier restarts, …` | Restore by hand. |
| You turned it off: the notice reads `The deck restarted; these agents were stopped: …` | Restore by hand. |
| You stopped the deck while it was bringing agents back. | The rest come back at the next start. |

The deck tries each agent once and brings back at most 64 per restart.

### Turn off bringing agents back

Agents come back on their own by default. To leave them all listed for you to restore by hand, set `restore_after_restart` to `false` in the `[daemon]` table of `config.toml`:

```bash
dot-agent-deck config set daemon.restore_after_restart false
```

The daemon reads it at each start; for a remote daemon, set it on that host. `DOT_AGENT_DECK_AUTO_RESTORE=off` (or `0`, `false`, `no`) in the daemon's environment turns it off too, `on` (`1`, `true`, `yes`) turns it on, and the variable wins over the file ([Configuration](configuration.md#configtoml-reference)).

### Before you stop, restart or upgrade

Before a restart the deck says what will become of each agent: `back with its conversation, waiting for you`, `starts over without its conversation; its saved task is not sent`, or `will not come back`, with the reason, such as `reviewer — will not come back. It was not started through the deck's launcher.` The desktop app's **Upgrade** and **Replace daemon** dialogs, the TUI's quit dialog (`When the deck starts again after Stop:`) and upgrade prompt, and `dot-agent-deck remote upgrade` all show it.

**A stop waits only for agents that would lose work.** `daemon stop`, `daemon restart`, the desktop app's **Stop daemon** and the TUI's **Stop** refuse while an agent runs that would start over or not come back, and name it; a `clear = true` worker between tasks does not hold the stop up. Both clients show a `Stop refused` dialog ending `To stop anyway, run: dot-agent-deck daemon stop --force`; neither stops anyway by itself. An upgrade asks before restarting a daemon that runs agents, and one with nobody to ask keeps the old daemon running.

## What is listed

Each item is work a restart stopped before it finished:

- **Units** that `dot-agent-deck dispatch` started, with their branch (`agent/dispatch-<name>`) and worktree, including a unit that had not received its task yet.
- **Orchestrations** started from a client or a schedule, as one item per team.
- **Other agents** you or a plain schedule started in a folder of yours, grouped under **Other agents**.

Each item shows its name, branch and worktree (or folder), who started it, its last recorded step and, when it can be read, a line of Git facts: whether the worktree exists, uncommitted changes, commits on no remote, whether the branch exists, and its pull request (`pull request open`, `merged`, `closed`, `no pull request`, or `pull request unknown` when the GitHub CLI could not tell). An item's details list its agents and whether each can come back, the ones the restart interrupted first; an item with more than 16 agents lists 16 and says how many more are not shown. Finished, closed or running work is listed only when it carries a report nobody received. The deck forgets old items after a while, leaving their worktrees and branches on disk, so reclaim what you do not need while it is listed.

### Reports nobody received

When the orchestrator or dispatcher a report was meant for is gone (after a restart, or because you closed it first), the deck keeps the report and lists it with the work that sent it. Each shows its id and `kept until <date>`; open the item's details, or run `interrupted show`, to read it. Report text is written by an agent and shown marked as untrusted.

## Open the list

### Desktop app

Each daemon with interrupted work shows a banner on the dashboard, such as `3 interrupted items from before the restart`, with **Show** and **Hide**. `I` on the dashboard opens it too; with several daemons that have work, open the one you want from its banner. `X` hides the banner (with several banners, use each one's **Hide**). The dialog takes the same keys as the TUI's list and has buttons for each: **Details**, **Show reports**, **Next reports**, **Previous reports**, **Reclaim**, **Dismiss**, **Dismiss all**, **Back** and **Restore**.

### TUI

A row above the footer, such as `3 interrupted items from before the restart`, shows `[Show I]` and `[Hide X]`. In command mode press `I` to open the list (press `Ctrl+D` first if you are typing in a pane), `X` to hide the row until the next restart.

| Key | Action |
|---|---|
| `j` / `k` or `Down` / `Up` | Select an item |
| `Enter` | Open the item's details; in the details, show its kept reports |
| `n` / `p` | Next or previous page of reports |
| `r` | **Reclaim** (asks first) |
| `d` | **Dismiss** |
| `D` | **Dismiss all** (asks first) |
| `s` | **Restore** ([Restore an Agent](interrupted-work-restore.md#desktop-app-and-tui)) |
| `y` / `n` | Answer a question |
| `Esc`, `q` or `I` | Back, or close the list |
| `X` | Hide the row |

`I` and `X` can be rebound as `interrupted_work` and `hide_interrupted_work` ([Keyboard Shortcuts](keyboard-shortcuts.md#actions-and-defaults)).

### From a shell

```bash
dot-agent-deck interrupted list                 # every item, newest first, with its id
dot-agent-deck interrupted show <id>            # one item, with the text of its kept reports
dot-agent-deck interrupted reclaim <id>         # remove its worktree, keep its branch
dot-agent-deck interrupted dismiss <id>...      # stop listing these items
dot-agent-deck interrupted dismiss --all        # stop listing every item (asks first)
```

`<id>` is the id `list` prints, or the item's name or branch when only one item has it. `interrupted restore` and `interrupted start-over` are on [Restore an Agent](interrupted-work-restore.md#from-a-shell).

| Option | Command | What it does |
|---|---|---|
| `--json` | `list` | Print JSON |
| `--no-git` | `list` | Skip the Git and pull request facts, for a faster answer |
| `--report <REPORT_ID>` | `show` | Show one kept report |
| `--reports-from <N>` | `show` | Show kept reports from the Nth on, a page at a time |
| `--dry-run` | `reclaim` | Say what reclaiming would do, change nothing |
| `--yes` | `dismiss --all` | Do not ask; needed without a terminal |

Exit status: 0 done, 1 refused or failed, 2 the running daemon does not support it, 3 no deck daemon is running.

## Reclaim a worktree

**Reclaim** removes the item's worktree and keeps its branch, so committed work and its pull request are untouched. It acts only on a worktree the deck created for that work; a folder of yours, or one a unit was dispatched into with [`--dir`](dispatcher-mode.md#continue-work-in-an-existing-directory), is left alone: dismiss those items instead.

> **Copy what you want to keep first.** Reclaim deletes the whole worktree folder, including files Git ignores. The branch keeps only what was committed.

The clients show what reclaiming would do, such as `Reclaim would remove its worktree and keep its branch.`, and act when you confirm; from a shell, `reclaim --dry-run` shows it. Commits on no remote do not stop a reclaim, and the deck tells you to push them.

The deck keeps the worktree and says why when it has uncommitted changes, holds other worktrees or Git checkouts, has an agent running in it, was moved or switched to another branch, was used by a later run (`Refused: a later run used this worktree, …`), or cannot be confirmed as the item's (`Refused: the deck cannot confirm this worktree is still this item's, …`). Fix what it names and reclaim again, or dismiss the item and remove the worktree yourself with `git worktree remove <worktree>`.

Reclaim does not delete the branch, and a kept branch blocks dispatching a unit of the same name: delete it with `git branch -D agent/dispatch-<name>` when you no longer need it.

## Dismiss

**Dismiss** takes an item off the list and changes nothing else; kept reports are still deleted on their `kept until` date. `d` dismisses the selected item at once, and **Dismiss all** (`D`, or `dismiss --all` from a shell) asks first and dismisses exactly the items it named. A dismissal is saved across restarts. If dismissing many items stops partway, the answer says how many may not have been dismissed; list the work again.

While the deck is still bringing agents back after a restart, it does not dismiss or reclaim an item whose agents it is about to bring back, including with **Dismiss all**: that item is refused with `Refused: the deck is bringing this item's agents back after its restart. …`, and the rest are dismissed. Once those agents are back, close any you do not want.

## Restore an agent

**Restore** brings back an agent the deck left listed, with its conversation, in the folder it was working in. Select the item and press `s` (or **Restore** in the desktop app), or run `dot-agent-deck interrupted restore <id> --only`. You choose **Restore and continue**, **Restore only**, or, for an agent that cannot be restored with its conversation, **Start over in this worktree**. The choices, which agents can be restored and what each refusal means are on [Restore an Agent](interrupted-work-restore.md).

## Agents can list, not change

An agent in a deck pane can run `interrupted list` and `interrupted show`, so a dispatcher can tell you what a restart left behind. Reclaiming, dismissing, restoring, starting over and sending a saved task are for you: from any program in a deck pane, including a shell or a client started there, they are refused with `Refused: this request came from an agent in a deck pane, …`. Use a terminal of your own, or a client started outside the deck's panes.

## Differences between the clients

- The desktop app shows a banner per daemon and asks you to pick one when several have interrupted work; the TUI shows the daemon it is attached to.
- The TUI's `I`, `X` and `T` can be rebound; the desktop app's keys are fixed. The desktop `T` sends the one waiting task; the TUI `T` sends the selected card's.

## When something goes wrong

| Symptom | Cause | What to do |
|---|---|---|
| `The running deck daemon does not support interrupted work. …` (exit 2), and no row or banner | The daemon needs upgrading. | Finish or stop its agents, then `dot-agent-deck daemon restart` and start the new daemon ([Recycling the daemon](troubleshooting.md#recycling-the-daemon)). |
| An agent did not come back after a restart | The notice names it under `Not brought back`, or a case in [When nothing comes back on its own](#when-nothing-comes-back-on-its-own) applies. | Open the item's details, which say why; restore it (`s`) or see [When an agent is not restored](interrupted-work-restore.md#when-an-agent-is-not-restored). |
| `Refused: the deck is bringing this item's agents back after its restart. …` | You dismissed or reclaimed an item right after a restart, while the deck was still bringing its agents back. | Wait until the notice says they are back, then close the agents you do not want. |
| The notice says an agent `was no longer listed in Interrupted work when the deck came to bring it back` | Its item left the list before the deck reached it, for example because it was dismissed. | If it is not running, start it again in its folder, or [dispatch the work again into that folder](dispatcher-mode.md#continue-work-in-an-existing-directory). |
| A restored agent does nothing | It is waiting for you. | Read its pane, then tell it to continue. |
| An agent started working on its own right after the restart | A script, a pipe or a full-path launch gave it a task the deck did not see. | Stop it if needed; send tasks as messages instead, or [turn off bringing agents back](#turn-off-bringing-agents-back). |
| A started-over agent sits at its prompt | It was sent nothing. | Read its branch, then [send its saved task](#send-saved-task) or tell it what to do. |
| `daemon stop` or **Stop** refuses and names agents | They would start over or not come back. | Close the ones you are done with, or run `dot-agent-deck daemon stop --force`. |
| `The deck could not check whether a stop is safe, so it stopped nothing.` | The daemon did not answer. | Try again. If it still does not answer, run `dot-agent-deck daemon stop --force`, which then prints the command that ends the daemon, such as `kill 1234`, and run that command on the daemon's computer. |
| `The deck could not read its whole work journal, …` | Part of the list's record is unreadable. | Reclaim and dismiss are refused until it reads again; remove a worktree yourself with `git worktree remove <worktree>` if needed, and report it with the [deck log](troubleshooting.md#enabling-debug-logs). |
| `The list could not be refreshed, so it may be out of date.` | The daemon did not answer. | Open the list again; check `dot-agent-deck daemon status`. |
| `pull request unknown` | The GitHub CLI is not installed, signed in, or answering. | Check `gh auth status`. Reclaim does not depend on it. |
| `No interrupted item has that id, name or branch.` or `More than one interrupted item matches; use the item's id.` | The name does not match exactly one item. | Use the id `interrupted list` prints. |
| `No deck daemon is running.` (exit 3) | Nothing is listening on the deck's socket. | Start the deck, or point `DOT_AGENT_DECK_ATTACH_SOCKET` at the daemon. |
| `close <name>` answers `unknown-unit` after a restart | The unit did not come back with its dispatcher. | Find it in `interrupted list`, and reclaim or dismiss it. |

## Sections that moved to other pages

### What the restored agent is told

Moved to [Restore an Agent](interrupted-work-restore.md#what-the-restored-agent-is-told).

### TUI and desktop app

Moved to [Restore an Agent](interrupted-work-restore.md#desktop-app-and-tui).

### From a shell

Moved to [Restore an Agent](interrupted-work-restore.md#from-a-shell).

### Which agents can be restored

Moved to [Restore an Agent](interrupted-work-restore.md#which-agents-can-be-restored).

### Warned while it runs

Moved to [Restore an Agent](interrupted-work-restore.md#warned-while-it-runs).

### Things to know

Moved to [Restore an Agent](interrupted-work-restore.md#things-to-know).

### When an agent is not restored

Moved to [Restore an Agent](interrupted-work-restore.md#when-an-agent-is-not-restored).
