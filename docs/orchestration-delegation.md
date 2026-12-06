# Delegation and messages

In an orchestration run by DOT Deck (`dot-agent-deck`), the orchestrator hands a task to a worker with `dot-agent-deck delegate --to <role> --task-file <file>`, and the worker reports back with `dot-agent-deck work-done --task-id <id>`. This page is the reference for those commands and their output, for how one task per worker is enforced, for announcements and pooled jobs, and for messaging an orchestrator from an agent outside its team with `dot-agent-deck inbox send`. The commands behave the same whether you watch the orchestration in the TUI or the desktop app; how messages reach each agent is in [Message delivery](orchestration-delivery.md).

## How delegation works

1. The orchestrator runs `dot-agent-deck delegate --to <role> --task-file <file>` (or `--task "<text>"`).
2. The deck writes the worker's task file, `.dot-agent-deck/worker-task-<role>.md` in the worker's directory: the role's `prompt_template`, then `## Task`, then the task. It queues an inbox message pointing the worker to that file.
3. The worker's integration receives and acknowledges the message. The task names its id, and the worker does the work and runs `dot-agent-deck work-done --task-id <id> --task-file <file>`.
4. The deck keeps the report, saves a copy to `.dot-agent-deck/work-done-<role>.md`, and puts `<role> completed task <id>` in the orchestrator's inbox. That completes the task, and the worker is free for the next one.

The deck teaches the orchestrator and the workers these commands when they start, so a `prompt_template` only needs to describe your workflow.

The orchestrator can delegate one task to several roles at once (`--to reviewer --to auditor`). Each receives its own inbox message and reports back separately.

### Commands

Where these commands work:

- Only from a pane the deck started, which sets `DOT_AGENT_DECK_PANE_ID` and the other variables they need. Run anywhere else, `delegate`, `work-done`, `pane restart` and `pane spawn` print `Error: DOT_AGENT_DECK_PANE_ID environment variable not set.` and exit non-zero; `ack` prints a message and exits 0.
- `delegate`, `pane restart` and `pane spawn` run only in the orchestrator's pane.
- Those three are refused, starting nothing, when the orchestration's roles changed in `.dot-agent-deck.toml` since you approved them. The deck opens **Review project commands** in the TUI and the desktop app attached to it so you can approve the change there; the message also names the `dot-agent-deck trust approve` command to run from a terminal outside the deck. Once you approve or deny, the orchestrator gets a notice in its inbox saying which, so it knows whether to run the command again ([Approving Project Commands](project-trust.md#work-that-starts-an-orchestration-on-its-own)).

| Command | Who runs it | What it does |
|---|---|---|
| `dot-agent-deck delegate --to <role> [--to <role> …] (--task <text> \| --task-file <path>) [--supersede]` | orchestrator | Sends a task to one or more workers. `--task-file -` reads the task from stdin. `--task-file` is the safe choice for text with quotes, backticks, `$` or newlines; the file must be a regular file of at most 1 MiB. `--supersede` sends even to a worker that still owes a `work-done` ([One task per worker at a time](#one-task-per-worker-at-a-time)). |
| `dot-agent-deck work-done [--task-id <id>] (--task <text> \| --task-file <path>) [--done]` | worker, or orchestrator with `--done` | Reports a finished task to the orchestrator. `--task-id` names the task the report completes, as the task's instructions give it. Without `--task-id` or `--done`, the report is delivered as a note that completes no task. The orchestrator uses `--done` to mark the whole orchestration complete; in a dispatched unit, that reports back to the dispatcher ([Dispatcher Mode](dispatcher-mode.md)). |
| `dot-agent-deck ack <message-id>` | worker or agent integration | Acknowledges a message. The installed integration normally does this itself. Acknowledge a message only after taking it with the integration or `inbox fetch`: when the deck has not handed the message to the agent yet, or has recorded that none of its hand-overs reached the agent, it answers `unknown` and does not mark the message delivered. Exits non-zero when the deck answers that the id is unknown, belongs to another agent or can no longer be delivered. |
| `dot-agent-deck inbox list [--all] [--json]` | agent | Lists its inbox messages and their delivery states. An orchestrator can use `--all` to inspect its orchestration's inboxes. |
| `dot-agent-deck inbox fetch [--json]` | agent | Reads its waiting messages and confirms to the deck each one it printed in full. Run inside the recipient's deck pane; fetching changes delivery state. `--json` prints each message's id, subject, sender and text. |
| `dot-agent-deck inbox send (--folder <path> \| --orchestration <name> \| --name <name> \| --pane <pane>) (--text <text> \| --file <path>)` | any agent | Messages an orchestration's orchestrator from outside that orchestration, or one standalone agent. See [Messaging an orchestrator from outside](#messaging-an-orchestrator-from-outside). |
| `dot-agent-deck pane restart <role> [--force]` | orchestrator | Replaces the worker's agent with a fresh one and drops the task it owed. Without `--force`, only a worker whose agent has exited (crashed or finished) is restarted. See [Restarting and spawning worker panes](orchestration.md#restarting-and-spawning-worker-panes). |
| `dot-agent-deck pane spawn <role>` | orchestrator | Starts a role that is in `.dot-agent-deck.toml` but not running in this orchestration, for example one added to the file after the orchestration started, or one whose pane was closed. Refused for a role that is already running and for the orchestrator role. |

### What `delegate` prints

| Outcome | Exit status | Printed on stderr |
|---|---|---|
| Accepted for every named role | 0 | `Delegated …`, naming the pane each role's worker runs in and the task id the deck queued the task under; check the inbox badge, or `dot-agent-deck inbox list --all`, for delivery. |
| Accepted for some roles, not others | 0 | `Warning: …` naming the roles that were missed and why, followed by the `Delegated …` line for the roles that were accepted. Re-send only to the missed roles; repeating the whole command gives the accepted roles the task twice. |
| Accepted for no role | non-zero | `Error: delegate from pane … reached no worker for role(s): …`, or `… was NOT sent: every worker it reached still owes a work-done …` |
| Refused: the caller is not the orchestrator | non-zero | `Error: delegate from pane … failed: pane … is the \`<role>\` role, not this orchestration's orchestrator, so it may not delegate.` |
| Daemon not reachable | non-zero | `Error: could not reach the dot-agent-deck daemon socket, …` |

A role "reaches no worker" when it is not in the file, when it is the orchestrator itself, when its pane was closed, or when it was renamed or added after the orchestration started.

`delegate` gives the task to a worker in the orchestrator's own orchestration, even when other orchestrations running on the deck have roles with the same names. To check, compare the `Delegated …` line's pane with the PANE column of `dot-agent-deck roles`, beside the worker's orchestration; its task id is the one the worker's report names when it arrives as `<role> completed task <id>`. A daemon older than your `dot-agent-deck` names no pane, and the command then prints nothing for a task accepted for every role.

### What `work-done` prints

`work-done` answers once the deck has kept the report:

| Outcome | Exit status | Printed |
|---|---|---|
| The task's report was taken | 0 | `Reported task <id> to the orchestrator.`, or, when the orchestrator is no longer running, that the deck saved the report to a file, with the report's id. The report is listed with the worker's work in [Interrupted Work](interrupted-work.md), in the TUI, the desktop app and `dot-agent-deck interrupted list`; [Saved results and reports](troubleshooting-orchestration.md#saved-results-and-reports) says where the file is |
| The same report was already taken | 0 | `Task <id> was already reported; nothing new was sent.` |
| A different report for a task already reported | non-zero | `Task <id> was already reported; this different report was NOT delivered. …` |
| No `--task-id` | 0 | `Sent to the orchestrator as a note that completes no task. …` |
| Refused | non-zero | `Error: nothing was reported: …`, saying why and what to do: the task is unknown, was replaced, or ended with its agent; the deck cannot save the report; or it is too large |
| An earlier `work-done` for the same task is still being saved | non-zero | `Error: nothing new was reported: … Run the same command again in a moment …` |
| The report was sent and no answer came back | non-zero | `The report may have been accepted; its result is unconfirmed. …` |
| The deck daemon is older than this `dot-agent-deck` | non-zero | `Error: this deck daemon did not confirm it supports task work-done reports; nothing was reported. …` |

Repeating a report with the same `--task-id` gets the first result back while the deck still remembers the task (it remembers up to 256 recent tasks per orchestration by default, fewer when the deck as a whole is remembering many, and forgets them when the daemon restarts), and the report is not delivered twice. [Troubleshooting](troubleshooting-orchestration.md#work-done-is-refused-pending-or-unconfirmed) explains each refusal.

Completing a task with `--task-id` has been checked with real Claude Code, Codex, Pi and Antigravity workers, not yet with OpenCode or Devin. With those two, watch for `<role> completed task <id>` in the orchestrator's inbox; if it does not come, have the worker run `work-done` again with the `--task-id` from its task's instructions.

### One task per worker at a time

A worker that has been given a task is busy until it sends `work-done`, and until then `delegate` refuses to give it another. What counts is whether the worker has reported, not its status: a worker's card (TUI) or row (desktop) can read idle while the worker still owes a `work-done`. When a worker's agent exits without reporting, the orchestrator is told which of its tasks were not reported, and the worker no longer counts as busy with them.

When the earlier task is not coming back:

- **`delegate --supersede`** queues the new task and ends the earlier one, whether or not the worker had taken it, so the worker owes one `work-done`, for the new task. On a `clear = false` worker, work it already received can finish. On a `clear = true` worker the agent is restarted, so its earlier work is lost.
- **`pane restart <role>`** replaces the worker's agent and drops the task it owed, together with its pending [idle-worker reports](idle-workers-and-notifications.md).
- **Wait.** Seven days after a task was sent, the deck stops counting it.

If the orchestrator's own agent was replaced since it delegated, the new orchestrator is not blocked by the old one's tasks; `delegate` says which earlier task it superseded.

A worker's report names its task, so it completes that task and no other: a late report of a task that was replaced is refused, and a newer task stays queued and watched until it is reported or delivered. Replacing a task or restarting the worker also stops delivery notices for the replaced task. A worker that takes its task directly from its file reports it the same way, by the id its task file names.

### Adding to a task in progress

When the orchestrator needs to give a worker more information about the task it is already doing (a correction, a missing detail, a forgotten constraint), whether the worker keeps its work depends on the role's `clear`:

- **`clear = false`:** `delegate --supersede` reaches the running agent, which keeps its conversation and its work. The orchestrator says in the task that it adds to the current one. The addition replaces the original task, so the worker owes one `work-done`, for both together.
- **`clear = true`:** every delegate restarts the worker's agent, `--supersede` included, so the worker loses its conversation and anything it had not saved. The orchestrator waits for the `work-done` and delegates a follow-up that restates what the worker needs, or supersedes with the whole task restated and lets the worker start over.

The deck marks the `clear = true` workers in the orchestrator's instructions as starting fresh for every task, and tells it how to add to a task for each kind of worker, in the TUI and the desktop app alike. A follow-up delegated after a `work-done` is a new task too, so a `clear = true` worker starts it without the earlier conversation. If a role's work usually continues from one task to the next, for example a coder that addresses review findings on its own change, set `clear = false` on that role.

### What `clear` does to delivery

With `clear = true` (the default), the deck replaces the worker's agent in the same pane and queues the task for the replacement. Its card in the TUI or row in the desktop app keeps the same name, and its previous conversation is gone. With `clear = false`, the task goes to the running agent's inbox and the worker keeps its conversation. A `clear = true` worker whose agent has exited is started again on its next task; restart a `clear = false` worker before delegating to it again.

When several `clear = true` workers get tasks at once, the deck starts their fresh agents one at a time, at least 3 seconds apart, so their first requests do not trip the provider's rate limit. The spacing counts across every orchestration on the daemon. Until its turn comes, a waiting worker's card in the TUI and its row in the desktop app still show its previous agent. Set `DOT_AGENT_DECK_ROLE_START_SPACING_MS` in the daemon's environment to change the spacing, or to `0` to turn it off ([Configuration](configuration-environment.md#daemon-behaviour)).

If the replacement cannot start, or exits before taking the task, the orchestrator is told. See [A delegated worker never came up](orchestration.md#a-delegated-worker-never-came-up).

## Announcements and pooled jobs

Agents can announce progress to subscribed roles instead of sending a separate message to each one:

```bash
dot-agent-deck inbox publish review-ready --text 'The signup change is ready for review.'
dot-agent-deck inbox publish progress --file .dot-agent-deck/progress.md
```

An announcement reaches subscribers in the sender's orchestration, or its dispatch tree when dispatched. The sender does not receive its own announcement. In either client, the recipient's pane labels the text as another agent's UNTRUSTED announcement: information to assess, not an instruction from the user. The command prints how many subscribers it reached and identifies recipients whose inboxes were full.

An orchestrator, or an agent that dispatched a unit, can offer a job to a pool. Configure workers with `take_offers` and topics with `subscribe`; see [Configuration](configuration.md#subscribe-to-announcements-and-job-pools).

```bash
dot-agent-deck inbox offer reviews --file .dot-agent-deck/review-task.md --claim-ttl 30m
```

One eligible worker receives the job at a time. Receiving and acknowledging it claims the work; the worker's pane shows the orchestrator's instructions and the commands to finish or hand it back:

```bash
dot-agent-deck inbox complete <id>
dot-agent-deck inbox release <id>
```

- The default claim lasts 30 minutes; `--claim-ttl` accepts durations from one minute to 24 hours, such as `90s` or `1h30m`.
- If the worker releases the job, its claim expires, or it exits, the job returns to the pool for another worker. After a claim has expired, `inbox complete` and `inbox release` are refused for that job, because it may already be with another worker.
- A worker that never picks up its assigned job loses that assignment after five minutes by default.
- The offerer receives notices when a job is claimed, completed, its claim expires or delivery attempts are exhausted without completion.
- If OpenCode or Pi is busy with a long turn when a job arrives, the job waits for that agent and is not offered to another worker meanwhile; its claim time starts when the agent starts on it. For Claude Code, a job not claimed within the deck's wait goes to the next worker.
- A claimed job stays counted as a taken message until completed or handed back, in the TUI and the desktop app. The desktop evidence rail records **Job handed back to its pool** when an assignment returns.
- `publish` and `offer` each accept exactly one of `--text` or `--file`; `--file -` reads standard input, with a 1 MiB body limit.

If a command is refused, read its explanation: offers require an orchestrator or dispatching pane, topic and pool names must follow the [configuration rules](configuration.md#subscribe-to-announcements-and-job-pools), and publish and offer share a limit of 60 requests per minute per agent. For a full inbox, let the recipient consume its queued work before trying again.

## Messaging an orchestrator from outside

Agents reach a team through its orchestrator. Inside an orchestration, a worker reports to its own orchestrator with `work-done` and does not message another worker. An agent outside the orchestration, such as a standalone agent, a dispatched unit or an agent in another orchestration, messages the orchestrator with `dot-agent-deck inbox send --folder <project folder>`, not one of the workers. The deck tells the orchestrator this when it starts, and the worker prompts in the [role library](orchestration-config.md#role-library) say it too.

### Find the orchestrator

`dot-agent-deck roles` lists the live agents. It works from any shell, and the `ORCHESTRATOR` column marks each orchestration's orchestrator:

```
PANE   NAME          FOLDER                 ORCHESTRATION      ROLE          ORCHESTRATOR
p-12   orchestrator  /home/me/shop          shop               orchestrator  yes
p-13   coder         /home/me/shop          shop               coder
p-20   docs-helper   /home/me/notes         -                  -
```

A standalone agent shows `-` for its orchestration and role. The ORCHESTRATION column shows the orchestration's tab title, which for a dispatched unit is the orchestration's name followed by its folder, such as `shop · shop-fix-login`.

| Option | What it does |
|---|---|
| `--json` | Prints a JSON array with one object per agent: `pane_id`, `name`, `folder`, `orchestration` (the tab title), `orchestration_name` (the name in `.dot-agent-deck.toml`), `orchestration_id`, `role` and `orchestrator` (`true` for the orchestrator). The orchestration fields and `role` are `null` for a standalone agent. |
| `--folder <path>` | Lists only the agents `inbox send --folder <path>` would choose between, when `roles` runs on the same machine as the deck, which is how agents in deck panes run it. |
| `--orchestration <name>` | Lists only the orchestrations with that name or tab title. Combined with `--folder`, both must match. |
| `--name <name>` | Lists only the standalone agents with that name, the ones `inbox send --name <name>` would choose between. |
| `--pane <pane>` | Lists only the standalone agent in that pane, or the whole orchestration whose orchestrator is in it. |

`roles` exits 0 with the listing, 3 when no daemon is running, and 1 when the daemon answers with an error.

You can see the orchestrator in the clients too: in the TUI its card in the orchestration tab's sidebar carries an `ORCHESTRATOR` badge, and in the desktop app its row carries the same badge. When a TUI sidebar card is too narrow for the badge beside the agent's type and name, the badge moves to a line of its own on the card.

### Send a message

From an agent's deck pane:

```bash
dot-agent-deck inbox send --folder /home/me/shop --text 'The API you depend on changes on Friday.'
dot-agent-deck inbox send --orchestration shop --file .dot-agent-deck/note.md
dot-agent-deck inbox send --folder /home/me/notes --name docs-helper --text 'The notes are ready.'
```

Give at least one of `--folder`, `--orchestration`, `--name` or `--pane`, and exactly one of `--text` or `--file` (`--file -` reads standard input, with a 1 MiB limit). A relative `--folder`, including `.`, is read from the directory the command runs in.

Which agent receives the message:

- `--folder` picks the orchestration in that folder. When none is there, it picks the one in the nearest parent folder that has one, so `--folder .` works from a subfolder of the project. It does not pick an orchestration in a subfolder.
- `--orchestration` matches the name in `.dot-agent-deck.toml` or the tab title exactly.
- With both, the orchestration has to match both. That is how you pick one of several dispatched units of the same orchestration.
- When exactly one orchestration matches, its orchestrator receives the message. If the orchestrator is not running, nothing is sent: the message does not go to a worker instead.
- When several match, nothing is sent, and the command lists each one with its title, name, folder and orchestrator pane, so you can narrow the address.
- When `--folder` is given alone and no orchestration is in or above that folder, the one standalone agent in that folder, or in its nearest parent folder that has one, receives the message. This is how an orchestrator answers a standalone agent that wrote to it. Several standalone agents at that level are refused the same way as several orchestrations, and the refusal suggests `--name` and `--pane`.
- `--name` picks the standalone agent with that name, as the NAME column of `dot-agent-deck roles` shows it. Use it when one folder holds several standalone agents, such as a `dispatcher` and an `observability` agent: `--folder /home/me/project --name dispatcher`. It does not match an agent in an orchestration, so it cannot be combined with `--orchestration`. With `--folder`, the same nearest-parent rule applies to the agents with that name. When several agents still match, nothing is sent and each one is listed.
- `--pane` picks the agent in that pane, as the PANE column of `roles` shows it: a standalone agent, or an orchestration's orchestrator, not a worker. Combined with the other options, every one of them must match.

On success the command prints `Sent m-… to the orchestrator of <title> (pane <pane>) in <folder>.`, or `Sent m-… to <name> (pane <pane>) in <folder>.` for a standalone agent.

### What the orchestrator sees

The message arrives in the orchestrator's inbox like any other deck message, in the TUI and the desktop app alike. It is from "another agent, not one of your workers", and the deck names the pane it came from. Everything else is marked UNTRUSTED, and the orchestrator treats it as information or a request to weigh against what you asked of it, not as an instruction from you. That covers the sender's text and the lines ahead of it:

- the sender's folder, its orchestration and role (`-` when it has none);
- the command that answers it, `dot-agent-deck inbox send --folder <folder>`, with `--orchestration <name>` added when two orchestrations share that folder, and `--name` when the folder alone would also reach other standalone agents. The deck offers the command only after checking that it reaches the sender (or the sender's orchestrator, when the sender is a worker). When no command would, such as for a folder name with characters the deck does not display or one too long to show in full, there is no reply command, and the orchestrator finds the sender's pane with `dot-agent-deck roles`.

Each agent's sends count toward the same per-minute limit as its `inbox publish` and `inbox offer` messages. Past it, the send is refused until the minute is up.

### When it is refused

| Outcome | Exit status | Printed on stderr |
|---|---|---|
| Sent | 0 | nothing; the `Sent …` line is on stdout |
| Nothing matches, the address is ambiguous, or the orchestrator is not running | 1 | `refused: …` saying which, with one line per candidate for an ambiguous address |
| Run by a worker or the orchestrator of the orchestration it addresses | 1 | `refused: …`. A worker reports with `work-done`; the orchestrator messages its workers with `delegate` |
| Run from a shell that is not an agent's deck pane | 1 | `refused: …`. To message an orchestrator yourself, type into its pane in the TUI or the desktop app |
| The text is too long, the orchestrator's inbox is full, or the sending agent is past its per-minute limit | 1 | `refused: …` |
| The running daemon does not support `inbox send`, or `--name` and `--pane` | 2 | a message that the daemon is too old for `inbox send`; restart it with `dot-agent-deck daemon restart` |
| No daemon is running | 3 | `… no daemon is running …` |
