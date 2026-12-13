# Delegation and messages

In an orchestration run by DOT Deck (`dot-agent-deck`), the orchestrator hands a task to a worker with `dot-agent-deck delegate --to <role> --task-file <file>`, and the worker reports back with `dot-agent-deck work-done --task-id <id>`. This page is the reference for those commands, for one task per worker, for announcements and pooled jobs, and for messaging an orchestrator from an agent outside its team with `dot-agent-deck inbox send`. The commands behave the same whether you watch in the desktop app or the TUI; how messages reach each agent is in [Message delivery](orchestration-delivery.md).

## How delegation works

1. The orchestrator runs `dot-agent-deck delegate --to <role> --task-file <file>` (or `--task "<text>"`).
2. The deck writes `.dot-agent-deck/worker-task-<role>.md` in the worker's directory (the role's `prompt_template`, then `## Task`, then the task) and queues an inbox message pointing the worker to it.
3. The worker receives the message, does the work, and runs `dot-agent-deck work-done --task-id <id> --task-file <file>` with the id its task names.
4. The deck saves the report to `.dot-agent-deck/work-done-<role>.md` and puts `<role> completed task <id>` in the orchestrator's inbox. The worker is free for the next task.

The deck teaches the roles these commands when they start, so a `prompt_template` only needs to describe your workflow. One task can go to several roles at once (`--to reviewer --to auditor`); each reports back separately.

### Commands

These commands work only in a pane the deck started; anywhere else `delegate`, `work-done`, `pane restart` and `pane spawn` print `Error: DOT_AGENT_DECK_PANE_ID environment variable not set.` `delegate`, `pane restart` and `pane spawn` run only in the orchestrator's pane, and are refused when the orchestration's roles changed since you approved them: the deck opens **Review project commands** in the desktop app and the TUI, the message names the `dot-agent-deck trust approve` command, and the orchestrator is told when you answer ([Approving Project Commands](project-trust.md#work-that-starts-an-orchestration-on-its-own)).

| Command | Who runs it | What it does |
|---|---|---|
| `dot-agent-deck delegate --to <role> [--to <role> …] (--task <text> \| --task-file <path>) [--supersede \| --addendum]` | orchestrator | Sends a task to one or more workers. `--task-file` (at most 1 MiB; `-` reads stdin) is safest for text with quotes, `$` or newlines. `--supersede` sends even to a worker that still owes a `work-done`, replacing its task. `--addendum` adds to the task the worker is doing instead ([Adding to a task in progress](#adding-to-a-task-in-progress)). |
| `dot-agent-deck work-done [--task-id <id>] (--task <text> \| --task-file <path>) [--done]` | worker, or orchestrator with `--done` | Reports the task `--task-id` names. Without `--task-id` or `--done`, the report is a note that completes no task. The orchestrator's `--done` marks the whole orchestration complete, which in a dispatched unit reports to the dispatcher ([Dispatcher Mode](dispatcher-mode.md)). |
| `dot-agent-deck ack <message-id>` | worker or agent integration | Confirms a message. The integration normally does this itself; acknowledge one yourself only after taking it with `inbox fetch`. |
| `dot-agent-deck inbox list [--all] [--json]` | agent | Lists its messages and their states; `--all` shows an orchestrator its whole orchestration. |
| `dot-agent-deck inbox fetch [--json]` | agent | Prints its waiting messages and confirms each one printed. |
| `dot-agent-deck inbox send …` | any agent | Messages an orchestrator from outside its orchestration ([Messaging an orchestrator from outside](#messaging-an-orchestrator-from-outside)). |
| `dot-agent-deck pane restart <role> [--force]` | orchestrator | Replaces the worker's agent and drops the task it owed; without `--force`, only an exited worker ([Restarting and spawning worker panes](orchestration.md#restarting-and-spawning-worker-panes)). |
| `dot-agent-deck pane spawn <role>` | orchestrator | Starts a role in `.dot-agent-deck.toml` that is not running in this orchestration. |

`delegate` prints `Delegated …` with the pane and task id for each role it reached, or a `Warning: …` naming the roles it missed: send again only to those, or the others get the task twice. It exits non-zero when it reached no role (`reached no worker for role(s)` or `every worker it reached still owes a work-done`), when the caller is not the orchestrator, or when the daemon is not reachable. A role reaches no worker when it is not in the file, is the orchestrator, was closed, or was renamed or added after the orchestration started. Tasks never go to another orchestration's roles, even ones with the same names.

### What `work-done` prints

| Printed | Exit | Meaning |
|---|---|---|
| `Reported task <id> to the orchestrator.` | 0 | Done. If the orchestrator is gone, it says the report was saved to a file instead, and the report is listed in [Interrupted Work](interrupted-work.md). |
| `Task <id> was already reported; nothing new was sent.` | 0 | The same report again. |
| `Sent to the orchestrator as a note that completes no task. …` | 0 | No `--task-id`. |
| `Task <id> was already reported; this different report was NOT delivered. …` | non-zero | A second, different report. |
| `Error: nothing was reported: …` | non-zero | Refused, with the reason: unknown, replaced or ended task, or a report the deck cannot save or that is too large. |
| `Error: nothing new was reported: … Run the same command again in a moment …` | non-zero | An earlier `work-done` for the task is still being saved. |
| `The report may have been accepted; its result is unconfirmed. …` | non-zero | No answer came back. Repeating the same report is safe. |
| `Error: this deck daemon did not confirm it supports task work-done reports; …` | non-zero | The daemon is older than this `dot-agent-deck`. |

[`work-done` is refused, pending or unconfirmed](troubleshooting-orchestration.md#work-done-is-refused-pending-or-unconfirmed) explains each refusal. With OpenCode and Devin workers, `--task-id` is not yet verified: if `<role> completed task <id>` does not reach the orchestrator, have the worker run `work-done` again with its task's id.

### One task per worker at a time

A worker that has been given a task is busy until it sends `work-done` for it, and `delegate` refuses to give it another. A worker's row or card can read idle while it still owes one. When a worker exits without reporting, the orchestrator is told which tasks went unreported, and they stop counting against the worker.

When the earlier task is not coming back:

- **`delegate --supersede`** ends the earlier task and queues the new one. A `clear = true` worker is restarted, losing its earlier work.
- **`delegate --addendum`** is for the opposite case, when the earlier task is still wanted and only needs more: [Adding to a task in progress](#adding-to-a-task-in-progress).
- **`pane restart <role>`** replaces the worker's agent and drops its task and pending [idle-worker reports](idle-workers-and-notifications.md).
- **Wait.** Seven days after a task was sent, the deck stops counting it.

A report completes only the task it names, so a late report for a replaced task is refused.

### Adding to a task in progress

To give a worker a correction, an answer to its question or a missing detail for the task it is doing, the orchestrator sends an addendum:

```bash
dot-agent-deck delegate --to coder --addendum --task-file '.dot-agent-deck/addendum.md'
```

The addendum reaches the agent that is working on the task, which keeps its conversation and its work, whatever the role's `clear` says. The worker reads it as a message from the orchestrator that names the task it adds to, and still sends one `work-done`, for the task and the addendum together. `delegate --addendum` prints `Addendum <id> sent to role <role> (pane <pane>), adding to task <task-id>.` for each worker it reached, and exits non-zero when it reached none.

It is refused, and nothing is sent, when:

- the worker owes no `work-done` for a task this orchestrator gave it: delegate the addition as a task of its own;
- the agent that took the task has exited or been replaced: delegate the task again with the addition included;
- the worker is already sending its report: delegate the addition as a new task once the report arrives;
- the deck is older than `delegate --addendum`: the message says the daemon cannot take addenda. Wait for the `work-done` and delegate a follow-up.

An addendum sent right after a `delegate` waits for that task to reach the worker, so it always arrives after the task. Both clients list it in the worker's messages like any other message, and the orchestrator is told if it does not reach the worker, or if the worker reports the task before taking it. Every agent the deck runs as a worker receives an addendum the way it receives a task; with OpenCode and Devin workers, the one report naming the task's id is not yet verified, as for any task. `--addendum` and `--supersede` cannot be combined: `--supersede` abandons the earlier task and replaces it, which restarts a `clear = true` worker.

A follow-up after the `work-done` is a new task, not an addendum, and a `clear = true` worker starts it with a fresh agent. The deck tells the orchestrator which workers start fresh for every task, so it restates what such a worker needs. If a role's work usually continues from one task to the next, such as a coder fixing review findings on its own change, set `clear = false` on it.

### What `clear` does to delivery

With `clear = true` (the default), the deck replaces the worker's agent in the same pane for each task and queues the task for the new agent; its row or card keeps its name. With `clear = false`, the task goes to the running agent's inbox and the worker keeps its conversation. A `clear = true` worker whose agent exited is started again on its next task; restart a `clear = false` one with `pane restart` before delegating again.

When several `clear = true` workers get tasks at once, the deck starts their agents at least 3 seconds apart, across the daemon, so their first requests do not hit the provider's rate limit; `DOT_AGENT_DECK_ROLE_START_SPACING_MS` in the daemon's environment changes that, and `0` turns it off ([Configuration](configuration-environment.md#daemon-behaviour)). If the new agent fails to start, the orchestrator is told ([A delegated worker never came up](orchestration.md#a-delegated-worker-never-came-up)).

## Announcements and pooled jobs

Agents can announce progress to subscribed roles in their orchestration (or dispatch tree):

```bash
dot-agent-deck inbox publish review-ready --text 'The signup change is ready for review.'
```

The sender does not receive its own announcement, and recipients see it marked as another agent's UNTRUSTED announcement. An orchestrator, or an agent that dispatched a unit, can offer a job to a pool of workers:

```bash
dot-agent-deck inbox offer reviews --file .dot-agent-deck/review-task.md --claim-ttl 30m
```

Configure workers with `take_offers` and topics with `subscribe` ([Configuration](configuration.md#subscribe-to-announcements-and-job-pools)). One eligible worker receives the job at a time and claims it by taking it; its pane shows the commands to finish it or hand it back:

```bash
dot-agent-deck inbox complete <id>
dot-agent-deck inbox release <id>
```

- A claim lasts 30 minutes by default; `--claim-ttl` takes one minute to 24 hours (`90s`, `1h30m`). When the worker releases the job, its claim expires, or it exits, the job returns to the pool, and `complete` or `release` for an expired claim is refused.
- A worker that does not pick up its job within five minutes loses it. An OpenCode or Pi worker busy with a long turn keeps the job until it starts on it.
- The offerer is told when a job is claimed, completed, expires or cannot be delivered.
- `publish` and `offer` take exactly one of `--text` or `--file` (`-` reads stdin, 1 MiB limit), and share a limit of 60 requests per minute per agent. A refusal explains itself; for a full inbox, wait for the recipient to work through it.

## Messaging an orchestrator from outside

Agents reach a team through its orchestrator. A worker reports to its own orchestrator with `work-done`. An agent outside the orchestration, such as a standalone agent, a dispatched unit or an agent in another orchestration, messages the orchestrator with `dot-agent-deck inbox send --folder <project folder>`.

### Find the orchestrator

`dot-agent-deck roles` lists the live agents from any shell; the `ORCHESTRATOR` column marks each orchestrator:

```
PANE   NAME          FOLDER                 ORCHESTRATION      ROLE          ORCHESTRATOR
p-12   orchestrator  /home/me/shop          shop               orchestrator  yes
p-13   coder         /home/me/shop          shop               coder
p-20   docs-helper   /home/me/notes         -                  -
```

`--json` prints one object per agent, and `--folder`, `--orchestration`, `--name` and `--pane` narrow the list the same way `inbox send` chooses. It exits 3 when no daemon is running. In the clients, the orchestrator's desktop row and TUI card carry an `ORCHESTRATOR` badge.

### Send a message

From an agent's deck pane:

```bash
dot-agent-deck inbox send --folder /home/me/shop --text 'The API you depend on changes on Friday.'
dot-agent-deck inbox send --orchestration shop --file .dot-agent-deck/note.md
dot-agent-deck inbox send --folder /home/me/notes --name docs-helper --text 'The notes are ready.'
```

Give at least one of `--folder`, `--orchestration`, `--name` or `--pane`, and one of `--text` or `--file` (`-` reads stdin, 1 MiB limit).

- `--folder` picks the orchestration in that folder or its nearest parent, so `--folder .` works from a subfolder. With no orchestration there, it picks the one standalone agent in that folder or its nearest parent.
- `--orchestration` matches the name in `.dot-agent-deck.toml` or the tab title; with `--folder`, both must match, which picks one of several dispatched units.
- `--name` picks a standalone agent by the NAME column of `roles`, for a folder with several standalone agents.
- `--pane` picks a standalone agent or an orchestrator by its pane.
- If the orchestrator is not running, nothing is sent; the message never goes to a worker instead. If several match, nothing is sent and the candidates are listed.

On success it prints `Sent m-… to the orchestrator of <title> (pane <pane>) in <folder>.`

### What the orchestrator sees

The message arrives like any deck message, from "another agent, not one of your workers", naming the sender's pane. The sender's text, folder, orchestration and role are marked UNTRUSTED, so the orchestrator weighs it against what you asked rather than obeying it. When the deck can, it adds the `dot-agent-deck inbox send --folder <folder>` command that answers the sender; otherwise the orchestrator finds the sender with `dot-agent-deck roles`.

### When it is refused

| Outcome | Exit | Printed |
|---|---|---|
| Sent | 0 | the `Sent …` line on stdout |
| Nothing matches, the address is ambiguous, or the orchestrator is not running | 1 | `refused: …`, with one line per candidate for an ambiguous address |
| Sent by a worker or the orchestrator of the addressed orchestration | 1 | `refused: …`: workers use `work-done`, and the orchestrator uses `delegate` |
| Run from a shell that is not an agent's deck pane | 1 | `refused: …`. To message an orchestrator yourself, type into its pane. |
| The text is too long, the inbox is full, or the sender is past 60 messages a minute (shared with `publish` and `offer`) | 1 | `refused: …` |
| The daemon is too old for `inbox send`, `--name` or `--pane` | 2 | restart it with `dot-agent-deck daemon restart` |
| No daemon is running | 3 | `… no daemon is running …` |
