# On-demand workers

With `on_demand = true` on a DOT Deck (`dot-agent-deck`) orchestration, opening it starts only the orchestrator, and each task the orchestrator sends to a role starts a new worker for it, an **instance** named `<role>-<N>` such as `reviewer-2`. Two tasks for one role run side by side in two instances, and an instance stays open for follow-ups until it is closed, by the orchestrator or by you. The mode is off by default; turn it on with one line in `.dot-agent-deck.toml`.

**On-demand workers will become the default in a later release.** To keep today's behaviour, where opening an orchestration starts every role and each role has one worker, set `on_demand = false` on the orchestration now.

## Turn it on

Add `on_demand = true` to the orchestration in `.dot-agent-deck.toml`:

```toml
[[orchestrations]]
name = "team"
on_demand = true

[[orchestrations.roles]]
name = "orchestrator"
command = "claude"
start = true
# prompt_template …

[[orchestrations.roles]]
name = "reviewer"
command = "claude"
description = "Reviews code changes"
```

The roles are written the same way as in any orchestration ([Orchestration configuration](orchestration-config.md#orchestrationsroles)). A block that `extends` another inherits its `on_demand` unless it sets its own. Start the orchestration as usual: the `Orch: team` mode in the desktop app's **New agent** or in the TUI's `Ctrl+n` form ([Orchestration](orchestration.md#3-start-the-orchestration)), or with `dot-agent-deck dispatch --orchestration team`.

**What you see:** only the orchestrator starts. No worker runs until the orchestrator gives a role its first task.

## What the orchestrator does

The deck tells the orchestrator how the mode works, so you give it requests as you would in any orchestration. It runs these from its own pane:

| Command | What it does |
|---|---|
| `dot-agent-deck delegate --to reviewer …` | Starts a new instance of `reviewer` (`reviewer-1`, then `reviewer-2`, …) with the task. A task to a role's name always starts a new instance, which knows only that task. |
| `dot-agent-deck delegate --to reviewer-2 …` | Sends a follow-up into `reviewer-2`'s running conversation, which still holds its earlier work. |
| `dot-agent-deck delegate --to reviewer-2 --addendum …` | Adds to the task `reviewer-2` is still working on, without restarting it ([Adding to a task in progress](orchestration-delegation.md#adding-to-a-task-in-progress)). Name the instance: an addendum to `reviewer` is refused. |
| `dot-agent-deck instance list` | Lists the open instances: `NAME`, `ROLE` and `STATE`, where `busy` means it still owes a report and `idle` means it is waiting. `--json` prints the same as JSON. |
| `dot-agent-deck instance close reviewer-2` | Stops that instance's agent and removes it. Prints `Closed instance reviewer-2`. In [Substrate](substrate.md), the deck also asks the cluster to delete its sandbox and everything in it; that can fail, and the deck does not tell you. |

Each worker's report names its instance and says that it stays open until closed, with the commands to send it a follow-up or close it. An idle instance costs memory, not provider requests.

On a deck that supports on-demand workers, a delegate waits up to 60 seconds for the deck's answer, since starting instances takes a moment; a delegate that starts nothing is answered as quickly as before. If no answer comes, it fails with a message that the delivery is unconfirmed and not to send the delegate again, since a resend would deliver the task twice or start more instances. `instance list` then shows what was started. When one of several roles in a delegate fails to start, the other targets still receive the task, and the reply names the role that did not start and why.

Within the orchestration, only the orchestrator closes instances: its workers cannot, the deck never closes one on its own (it [reminds the orchestrator](#reminders-about-idle-instances) instead), and `instance list` and `instance close` are refused from any pane but the orchestrator's. You can close one yourself ([Seeing and closing instances yourself](#seeing-and-closing-instances-yourself)). `instance` commands in an orchestration without `on_demand = true` are refused too, because its workers are addressed by role name.

## Reminders about idle instances

When an instance has been idle for 30 minutes, the deck sends the orchestrator a reminder that it has idle agents, with the commands to list them, ask one what it is doing, and close the ones it no longer needs. The orchestrator decides; the deck closes nothing. There is nothing to turn on, and the reminder arrives in the orchestrator's pane in both the desktop app and the TUI.

- **When:** after 30 minutes idle, then 1 hour, 6 hours and 24 hours after each reminder before it, and then no more for that instance. When the instance gets new work, its schedule starts over.
- **One reminder for the whole orchestration**, however many instances are idle, and no further one while the last still waits to be read.
- **Not counted as idle:** an instance that still owes a report or has a message it has not read, is working, is waiting for you (**Needs Input**, or it said so with `dot-agent-deck waiting`), is waiting for a command it started, stopped on an error, or is blocked by its provider. For an agent that reports no status to the deck, only a report it owes or a message it has not read counts.

If your orchestrator keeps instances you want gone, ask it in its pane to close them, or close them yourself ([Seeing and closing instances yourself](#seeing-and-closing-instances-yourself)).

## Instances sharing one working tree

On a deck on your own machine or a server, every instance works in the orchestration's directory. The deck tells the orchestrator that several instances of one role can work at the same time when their tasks do not depend on each other, and what is safe in a shared directory:

- **Instances that edit in parallel** usually want a git worktree each, even when they edit different files: one instance's build or tests can fail on another's half-finished edit, and one can commit another's unfinished changes. The orchestrator says in each task which worktree to work in, and has one instance combine the results.
- **Instances that only read**, such as reviewers, can share a directory while nobody is editing it.

The deck does not create those worktrees itself, and how your team divides its work is yours to decide: put it in the orchestrator's `prompt_template`, or ask the orchestrator in its pane.

On a deck installed in a cluster, an orchestration [starts from a git repository](substrate.md#run-an-agent-in-substrate).

## Seeing and closing instances yourself

The orchestration shows what is running: its orchestrator and one card per open instance, named like `reviewer-2`, with the instance's status, such as **Idle** for one that reported and waits. A declared role with no open instance has no card. An instance the orchestrator closed disappears.

- **In the desktop app**, the orchestration's group has a row for each instance. Press the stop control on the instance's row, then **Close agent**, to stop that instance alone. The confirmation reads `Close this instance only?`. **Close** on the group header stops the whole orchestration.
- **In the TUI**, the orchestration's tab has a card for each instance. To close one, click its card or pane, press `Ctrl+d` if you are typing, then `Ctrl+w`. The confirmation reads `Close this instance only?`; choose **Close**, and only that instance stops. `Ctrl+w` on the orchestrator's card or pane still closes the whole tab, with `Close this tab and all its agents?`.
- **From a shell**, `dot-agent-deck close --pane <PANE_ID>` closes one instance, without the `strands-orchestration` refusal a declared role of a running orchestration gets ([Closing Agents](closing-agents.md)). `dot-agent-deck instance list --json`, run by the orchestrator, gives each instance's pane id.

You can also ask the orchestrator in its pane: for "list your instances" it runs `instance list`, and for "close reviewer-2" it runs `instance close`. A forgotten instance stays open, with [reminders to the orchestrator](#reminders-about-idle-instances), until one of these closes it, or until you close the whole orchestration.

## After compaction and after a restart

When the orchestrator's conversation is compacted or cleared, the instructions the deck sends it again include the instances that are open, with each one's role and state ([When the orchestrator's conversation is compacted or cleared](orchestration.md#when-the-orchestrators-conversation-is-compacted-or-cleared) lists which agents get them).

On your own machine or a server, when the deck's daemon restarts, the orchestrator comes back, and so does each instance that still owed a report, was working, was waiting for you or had stopped on an error, under its name and as other agents come back ([Interrupted Work](interrupted-work.md)). **An idle instance does not come back**: the notice after the restart names it under `Not brought back`, and it stays in Interrupted work, where you can restore it with its conversation. The orchestrator is told how many of its idle instances were left; it delegates to the role for a new one. A deck installed in a cluster, which does not run orchestrations yet, [keeps its agents running](substrate.md#when-the-deck-restarts) while it restarts.

Until the others are back, `instance list` and `instance close` keep asking for up to a minute before they answer, the instructions sent after a compaction say the list may be incomplete and name the instances still coming back, and a new instance does not take the name of one coming back. Numbering continues across the restart: when you closed `reviewer-2` before it, the next instance of `reviewer` is `reviewer-3`, not a second `reviewer-2`.

A follow-up that names an instance still coming back waits a moment for it. If the instance is not back by then, the delegate is refused with nothing sent, and the message says to send it again in a few seconds. This works the same whether you use the desktop app or the TUI.

If the deck cannot save an instance's number (a full disk, or a state folder it cannot write to), it does not start that instance. The delegate's answer names the file and the error, so a later restart never gives that name to a different worker.

If the file that keeps those numbers is damaged or cannot be read, the deck starts no new instance until it can: the delegate's answer names the file. Instances already open keep working, and you can still list and close them. Delete the file to start new instances again; the deck then no longer knows which numbers closed instances had, so numbering can restart from 1.

## When the daemon is older than the mode

An on-demand orchestration needs a daemon that supports it. With an older daemon:

- **TUI and `dispatch`:** opening an orchestration with `on_demand = true` is refused with ``this orchestration sets `on_demand = true`, which the running daemon does not support (it would start every role at once). Nothing was started.`` Orchestrations without the flag open as before.
- **Desktop app:** opening **any** orchestration is refused with `This daemon predates on-demand orchestrations, so this app opens no orchestration on it. Nothing was started.`, including one without `on_demand`, so that an on-demand orchestration never opens with every role started. This differs from the TUI, which refuses only orchestrations that set `on_demand = true`. Single agents open as before.
- **`instance list` and `instance close`:** exit with status 2 and `the running deck daemon predates on-demand instances`.

In each case, restart the daemon on the current release: **Upgrade** or **Replace daemon** in the desktop app ([Daemons](desktop/daemons.md#upgrade-the-cli-and-the-daemon-on-this-machine)), or relaunch the TUI from the current release and press `S` at its version prompt ([After upgrading](upgrading.md#after-upgrading)). Until you can, the TUI still opens orchestrations without `on_demand` on the older daemon.
