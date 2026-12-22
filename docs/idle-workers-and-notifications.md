# Idle Workers & Notifications

When a worker in an [orchestration](orchestration.md) gets stuck (it stops responding, sits at a prompt, stops on an error, runs out of provider credits, or exits without finishing its task), DOT Deck (`dot-agent-deck`) sends a report to the orchestrator. There is nothing to turn on: every orchestration gets the reports, and `worker_response_timeout_minutes` in `.dot-agent-deck.toml` sets how long a worker may take. What the orchestrator does next depends on the instructions you give it.

Reports go only to orchestrators, whether the orchestration is on the desktop app's Dashboard, in a TUI tab, or started by a dispatcher or a schedule; a standalone agent gets none. A dispatcher is told separately when a unit it started waits for you ([Dispatcher Mode](dispatcher-mode.md#when-a-unit-waits-for-you)). Apart from a notification for a question an agent left waiting ([When a question waits](session-management.md#when-a-question-waits)), the deck does not message you itself; see [Get notified when a run needs you](#get-notified-when-a-run-needs-you).

## The reports

Each report arrives in the orchestrator's pane as a deck notice, in both clients, and asks it to decide what to do.

| Report starts with | Sent when | What the orchestrator should do |
|---|---|---|
| `A delegated worker has not responded with work-done` | No `work-done --task-id <id>` within `worker_response_timeout_minutes` (default 120) of the task arriving. A `work-done` without the id leaves the task owed. | Check the worker; it may just be busy. |
| `Task m-… to the worker in role … has not reached the worker` | No receipt after five minutes; the report says why when the deck knows, such as an unsent draft in the worker's input. | Check the worker's inbox badge and pane before repeating the task. |
| `Task m-… … may or may not have reached the worker` | The deck lost track of whether a Claude Code, OpenCode or Pi worker got it. The worker's card offers **Retry** and **Cancel**. | Check the worker's pane before delegating again. |
| `Task m-… … is undeliverable` | The worker's pane ended first, the deck reached its delivery limit, or you cancelled it. | Check the worker's pane first: it may have the task. A `work-done --task-id` for it still counts. |
| `Task m-… … was cancelled by the user after the deck had handed it over` | You pressed **Cancel** on a task the worker may have. | Check the worker's pane. |
| `Correction: task m-… to the worker in role …` | A task reported as not arrived, uncertain, undeliverable or cancelled reached the worker after all. | If it went to another role too, it may be done twice. |
| `A delegated worker is waiting for input` | A worker with an unfinished task has waited for input for 30 seconds. Includes the pane's last lines. | Answer it, or tell you. |
| `A delegated worker stopped on an error` | A worker with an unfinished task ended its turn on an error (rate limit, outage) and has not resumed in 30 seconds. Claude Code, Codex, OpenCode and Antigravity only. Includes the pane's last lines. | Delegate again with `--supersede`, give the task to another role, or tell you. |
| `⚠ delegated worker exited without work-done` | The worker's agent exited before reporting; names the unreported tasks. | Delegate them again; restart a `clear = false` worker first with `dot-agent-deck pane restart <role>`. |
| `⚠ delegated worker never came up` / `⚠ delegated worker respawn failed` | A `clear = true` worker restarted for a new task did not start, usually because the role's `command` fails. | Tell you, or use another role ([A delegated worker never came up](orchestration.md#a-delegated-worker-never-came-up)). |
| `⚠ delegated worker blocked by a provider usage limit` | A worker with an unfinished task shows **Blocked**. | If it is still Blocked, use another role or tell you. |
| `This orchestration has agents that have been idle for 30 minutes or more` | [On-demand workers](orchestration-on-demand.md#reminders-about-idle-instances) only: a worker with no task has been idle for 30 minutes, then 1, 6 and 24 hours after each reminder. One reminder covers all of them. | List them, and close the ones it no longer needs. |

For Claude Code, "waiting for input" means a permission prompt; a question asked in plain text just ends the turn, so only the timeout report covers it. Pi and Devin report no failed turn, so the timeout report covers them too ([Which agents report which status](session-management.md#which-agents-report-which-status)). The `⚠` reports name the worker by pane id; the [daemon log](troubleshooting.md#enabling-debug-logs) names its role.

## Change how long a worker may take

Set the top-level key `worker_response_timeout_minutes` in the `.dot-agent-deck.toml` that defines the orchestration:

| Value | Effect |
|---|---|
| not set | `120` minutes |
| `0` | The timeout report is off. The other reports and `work-done` still reach the orchestrator. |
| `1`–`10080` | That many minutes (up to seven days). |
| anything larger | Ignored: `120` is used, with a warning in the daemon log. |

The value is read from the orchestration's directory, also for workers running elsewhere, such as a dispatched unit's worktree. A change applies to the next task delegated.

### Put the key above the first table header

`worker_response_timeout_minutes` is a top-level key, so it must come **before** the first `[...]` or `[[...]]` header. Written further down, TOML makes it part of the table above it, where the deck ignores it: `dot-agent-deck validate` still prints `Config is valid.` and the timeout stays at 120 minutes.

```toml
worker_response_timeout_minutes = 45

[[orchestrations]]
name = "my-project"

[[orchestrations.roles]]
name = "orchestrator"
command = "claude"
start = true
```

**Check:** the first line of the file that is not a comment or blank is a top-level key, not a `[`-header.

## Tune or turn off the other reports

The waiting-for-input and stopped-on-an-error reports share one daemon setting, and so does a dispatcher's report that a unit is waiting for the user ([Dispatcher Mode](dispatcher-mode.md#when-a-unit-waits-for-you)). Set it in the environment that starts the daemon, and restart a running daemon ([Setting the delivery variables](orchestration-delivery.md#setting-the-delivery-variables)).

| Variable | Default | Values |
|---|---|---|
| `DOT_AGENT_DECK_WAITING_NOTICE_DEBOUNCE_MS` | `30000` | Milliseconds a worker must stay waiting, or stopped on an error, before it is reported, at most `600000`. `0` turns these reports off. |

```bash
DOT_AGENT_DECK_WAITING_NOTICE_DEBOUNCE_MS=0 dot-agent-deck
```

A prompt answered, or a worker that resumes, within that time produces no report, and a worker is reported at most once every four such windows.

## What to expect

- **One timeout report per task**, however long the worker is stuck. The timeout counts time, not activity, so a busy worker on a long task is reported too.
- **A `work-done --task-id <id>`, closing the worker's pane, or `pane restart` cancels pending reports** for its tasks. A restart also cancels the tasks the old worker owed, so delegate any still needed again.
- **Reports go only to the orchestrator that delegated the task**, and are dropped if it is gone. Nothing is reported about the orchestrator itself.
- **Reports do not act on the worker**; the orchestrator decides.
- **Restarting the daemon forgets tasks in progress**, so tasks delegated before the restart are not reported.
- **A waiting report can outlive the prompt**, for example when a Claude Code or Codex subagent's wait ends after the report was sent.

## Get notified when a run needs you

Give the orchestrator a way to send a message (an MCP server for your chat app, or a script that posts to one) and say in its `prompt_template` when to use it:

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

Let only the orchestrator send messages (workers put questions in their `work-done` report), and keep the channel's credentials in the agent's own configuration, out of the repository. A long session's compaction can lose the instruction, but the deck's own reports arrive regardless. **Check:** ask the orchestrator in its pane to send a test notification.

## See also

[Orchestration](orchestration.md), [Configuration](configuration.md), [Schedules](scheduled-tasks.md), [Troubleshooting](troubleshooting.md).
