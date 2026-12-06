# Idle Workers & Notifications

When a worker in an [orchestration](orchestration.md) gets stuck (it stops responding, sits at a prompt, stops on an error, runs out of provider credits, or exits without finishing its task), DOT Deck (`dot-agent-deck`) sends a report to the orchestrator. There is nothing to turn on: the reports come with every orchestration, and `worker_response_timeout_minutes` in `.dot-agent-deck.toml` sets how long a worker may take. What the orchestrator does next, such as chasing the worker, handing the task to another role, or telling you, depends on the instructions you give it.

Reports are sent only inside an orchestration: an **ORCHESTRATION** group on the desktop app's Dashboard, an orchestration tab in the TUI, or an orchestration started by a dispatcher or a schedule. A standalone agent and a single-agent schedule get none. Apart from one notification for a question an agent has left waiting ([When a question waits](session-management.md#when-a-question-waits)), the deck does not message you itself; to be notified on your phone, see [Get notified when a run needs you](#get-notified-when-a-run-needs-you).

## The reports

Each report waits in the orchestrator's inbox and reaches its conversation through the installed integration, in both clients. Its `Sent by:` line identifies a deck notice, and it asks the orchestrator to decide what to do. The desktop tile and TUI card show the [delivery badge](orchestration-delivery.md#delivery-in-the-desktop-app-and-the-tui); the desktop handoff rail also tracks worker handoffs.

| Report starts with | Sent when | Setting |
|---|---|---|
| `A delegated worker has not responded with work-done` | The worker has not reported the task with `work-done --task-id <id>` within `worker_response_timeout_minutes` (default 120) of receiving it. A plain `work-done` without the task's id is a note and leaves the task owed. | [`worker_response_timeout_minutes`](#change-how-long-a-worker-may-take) |
| `Task m-… to the worker in role … has not reached the worker` | The task still has no receipt after five minutes; the report says whether it is queued or was taken without acknowledgement and, when the deck is holding the doorbell for the worker, why: for example an unsent draft in its input, a paste that has not finished, a prompt it may be waiting at, or that the deck does not type into that agent and it has to be sent a prompt. The report gives the reason as it stood when it was sent; the worker's card or tile shows the current one. | none needed for normal use |
| `Task m-… to the worker in role … may or may not have reached the worker` | The deck handed the task to a Claude Code, OpenCode or Pi worker, lost track of whether it arrived, and its marked repeats did not settle it. The worker's card or tile offers **Retry** and **Cancel**. | none |
| `Task m-… to the worker in role … is undeliverable` | The deck has stopped trying to deliver the task, and the report says why: the worker's pane ended before it took the task (the command started in the pane exited, with its exit code, the deck's connection to the pane ended, or the pane was closed or replaced), it was handed over as many times as the deck allows, or you cancelled it before it arrived. A pane ending doesn't prove that an agent started in the background ended, so check the worker before you give the task to another. Unless you cancelled it before it arrived, the report says the worker may have the task and asks the orchestrator to check the worker's pane first. A task handed over as many times as the deck allows can still be reported done. | none |
| `Task m-… to the worker in role … was cancelled by the user after the deck had handed it over` | You pressed **Cancel** on a task that may already have reached the worker, which may be working on it. | none |
| `Correction: task m-… to the worker in role …` | A task the orchestrator was told had not arrived, was uncertain, undeliverable or cancelled reached the worker after all. If the task was already given to someone else, it may now be done twice. | none |
| `A delegated worker is waiting for input` | A worker that has not finished its task has been waiting for input for 30 seconds. | `DOT_AGENT_DECK_WAITING_NOTICE_DEBOUNCE_MS` |
| `A delegated worker stopped on an error` | A worker that has not finished its task ended its turn on an error, such as a provider rate limit or outage, and has not started working again within 30 seconds. Its card shows **Error** (desktop **error**). Sent for Claude Code, Codex, OpenCode and Antigravity workers. | `DOT_AGENT_DECK_WAITING_NOTICE_DEBOUNCE_MS` |
| `⚠ delegated worker exited without work-done` | The worker's agent exited before it reported. The report names the tasks it had not reported. | none |
| `⚠ delegated worker never came up` | A `clear = true` worker restarted for a new task exited before it took the task, so the task was not delivered. | none |
| `⚠ delegated worker respawn failed` | A `clear = true` worker could not be restarted at all, usually because the role's `command` fails, so the task was not delivered. | none |
| `⚠ delegated worker blocked by a provider usage limit` | A worker that has not finished its task shows **Blocked**: its provider's usage limit or credits ran out. | none |

What each report means for the orchestrator's next step:

- **A task not yet acknowledged** produces a delivery notice for the orchestrator. Check the worker's inbox badge and pane before asking it to repeat the task.
- **Uncertain, or cancelled after it was handed over:** the worker may or may not have the task. The report asks the orchestrator to check the worker's pane before delegating it again. A correction may follow if the deck later learns the worker has it; go by the pane, not by the absence of a correction.
- **Undeliverable:** the deck will not deliver the task again. Before delegating it again, giving it to another role or telling you, the report asks the orchestrator to check the worker's pane, because a task the deck handed over before giving up can still have reached it; a `work-done --task-id` report for it is to be trusted over this report. Otherwise the task can be done twice. [Delivery in the desktop app and the TUI](orchestration-delivery.md#delivery-in-the-desktop-app-and-the-tui) explains **Retry** and **Cancel**.
- **Waiting for input** includes the last lines of the worker's pane, so the orchestrator can see what needs an answer.
- **Waiting for input** depends on the agent. For Claude Code it means a permission prompt; a Claude Code worker that asks a question in plain text simply ends its turn, so only the timeout report covers it. [Session Management](session-management.md) lists what each status means per agent.
- **Stopped on an error:** the worker does not go on with the task by itself, and still counts as busy with it. The report includes the last lines of the worker's pane, where the error usually is. To have the same worker try again, the orchestrator delegates the task to that role again with `--supersede`; otherwise it gives the task to another role or tells you. A worker whose provider refused it for a usage limit or credits gets the **Blocked** report instead. Pi and Devin report no failed turn to the deck, so their workers get neither report; the timeout report covers them ([Which agents report which status](session-management.md#which-agents-report-which-status)).
- **Exited:** the worker's unfinished tasks end with it and no longer count as busy. Delegate that work again. A `clear = false` worker has to be started again first (`dot-agent-deck pane restart <role>`); a `clear = true` worker is started for its next task. A report the deck had already begun accepting when the worker exited can still settle its task; a new report for a task that has already ended is refused.
- **Never came up** and **respawn failed:** re-delegating to the same role runs the same `command` and fails the same way until the role's configuration is fixed, so the orchestrator should tell you or give the task to another role. See [A delegated worker never came up](orchestration.md#a-delegated-worker-never-came-up).
- **Blocked:** a usage limit can clear on its own. The report asks the orchestrator to check the worker's card first: if it still shows Blocked, give the task to another role or tell you; if the worker is working again, keep waiting.

The exited, never-came-up, respawn-failed and blocked reports name the worker by its pane id, not by its role. The pane id usually contains a form of the orchestration's name. The [daemon log](troubleshooting.md#enabling-debug-logs) line written beside each report names the role and, where there is one, the error.

Native delivery leaves your input box alone. If the doorbell is needed, it waits while anything typed into the input box hasn't been checked; see [A deck prompt waits while you have an unsent draft](orchestration-delivery.md#a-deck-prompt-waits-while-you-have-an-unsent-draft).

## Change how long a worker may take

The idle-worker report (`A delegated worker has not responded with work-done`) is controlled by `worker_response_timeout_minutes` in the `.dot-agent-deck.toml` that defines the orchestration.

| Value | Effect |
|---|---|
| not set | `120` minutes |
| `0` | The idle-worker timeout report is off. The other reports on this page, message-delivery notices and `work-done` still reach the orchestrator. |
| `1`–`10080` | That many minutes (up to seven days). |
| anything larger | Ignored: `120` minutes is used and the daemon log records a warning. |

The deck reads the value from the orchestration's directory. A worker running in another directory (a dispatched unit's worktree, for example) uses the orchestration's file too; the worker's own `.dot-agent-deck.toml` is read only when the orchestration's is missing or cannot be parsed. A change applies to the next task the orchestrator delegates; nothing needs restarting.

### Put the key above the first table header

`worker_response_timeout_minutes` is a top-level key, so it must come **before** the first `[...]` or `[[...]]` header in the file. Written further down, TOML makes it part of the table above it, where the deck ignores it: the file still loads, `dot-agent-deck validate` still prints `Config is valid.`, and the timeout stays at 120 minutes.

Wrong, at the end of the file, where it belongs to the last role:

```toml
[[orchestrations]]
name = "my-project"

[[orchestrations.roles]]
name = "orchestrator"
command = "claude"
start = true

worker_response_timeout_minutes = 45
```

Right, above every table header:

```toml
worker_response_timeout_minutes = 45

[[orchestrations]]
name = "my-project"

[[orchestrations.roles]]
name = "orchestrator"
command = "claude"
start = true
```

Comments and blank lines before it are fine. **Check:** the first non-comment, non-blank line of the file is the `worker_response_timeout_minutes = …` line (or another top-level key), not a `[`-header.

## Tune or turn off the other reports

The waiting report and the stopped-on-an-error report share one environment setting. They are read by the daemon, so set them on the command that starts the daemon and restart a daemon that is already running; see [Setting the delivery variables](orchestration-delivery.md#setting-the-delivery-variables).

| Variable | Default | Values |
|---|---|---|
| `DOT_AGENT_DECK_WAITING_NOTICE_DEBOUNCE_MS` | `30000` | Milliseconds a worker must stay waiting, or stopped on an error, before it is reported, at most `600000` (larger values are capped). `0` turns both reports off. |

Each of the two reports is sent at most once per wait or failure, and at most once per worker every four debounce windows (two minutes by default); a worker still waiting when that interval ends is reported then. A prompt you answer yourself, or a worker that starts working again, within the debounce window produces no report.

```bash
DOT_AGENT_DECK_WAITING_NOTICE_DEBOUNCE_MS=0 dot-agent-deck
```

## What to expect

- **One idle-worker report per task.** A worker stuck for a day produces one report, not a series.
- **A `work-done --task-id <id>` report cancels the pending reports for that task**, even one that arrives a second before the deadline. A plain `work-done` is a note and cancels nothing.
- **Closing the worker's pane, or `dot-agent-deck pane restart <role>`, cancels them too.** A restart also cancels the tasks the old worker still owed, so delegate any of them that is still needed again. A delegation that was waiting for the restart to finish is delivered to the replacement and watched as usual.
- **Reports go only to the orchestrator that delegated the task.** If that orchestrator is gone when a report is due (its pane closed, or a different agent now runs in it), the report is dropped.
- **Reports do not act on the worker.** Sending a report does not stop, restart or interrupt the worker; the orchestrator decides what happens next.
- **Restarting the daemon forgets the tasks in progress.** Tasks delegated before the restart are not reported; tasks delegated after it are.
- **The timeout counts time, not activity.** A worker busy on a long task is still reported when the timeout passes; the orchestrator can ignore it. That is why the default is two hours.
- **Two overlapping tasks for one worker** (possible only with `delegate --supersede`) can occasionally produce one report too many, or leave one task unreported.
- **Waiting reports can outlive the prompt.** A wait raised by a Claude Code or Codex subagent ends when that subagent stops or fails: the worker's desktop row leaves **needs input** (its TUI card leaves **Needs Input**), and a waiting report not yet sent is cancelled. One already sent stays sent, so the orchestrator can receive a report about a prompt that is gone.
- **The deck sends no report about the orchestrator itself.** If the orchestrator's agent crashes, or the orchestration fails before any agent starts, nobody receives a report.


## Get notified when a run needs you

To be told on your phone when a run needs you, give the orchestrator a way to send a message (an MCP server for your chat app, or a script that posts to one) and say in its `prompt_template` when to use it: when one of these reports arrives, and wherever your workflow stops to wait for you. For example:

```toml
[[orchestrations.roles]]
name = "orchestrator"
command = "claude"
start = true
prompt_template = """
…your workflow…

Notifications: when you receive a dot-agent-deck daemon report, or when you stop to wait for the user,
send one message with the notify tool. Start it with the repository name and the task. Do not wait for,
check, or retry the delivery.
"""
```

What works well:

- **Let only the orchestrator send messages.** Have workers put their questions in their `work-done` report instead, so only one agent needs the messaging tool.
- **Notify only where you may have walked away**, and start each message with the repository and task.
- **Send and carry on.** A failed send should cost one notification, not the run.
- **Keep the channel's credentials and chat ids in the agent's own configuration**, out of the repository. The deck does not read or store them.

An instruction in a prompt can be lost when a long session is compacted, so a notification you asked for may not be sent. The deck's own reports do not depend on the prompt and arrive when they are due.

**Check:** ask the orchestrator, in its pane, to send a test notification with the tool you gave it, and confirm the message arrives.

## See also

- [Orchestration](orchestration.md): roles, delegation and `work-done`
- [Configuration](configuration.md): the rest of `.dot-agent-deck.toml` and the environment variables
- [Schedules](scheduled-tasks.md): runs that start on a timer and finish while you are away
- [Troubleshooting](troubleshooting.md): the daemon log and other problems
