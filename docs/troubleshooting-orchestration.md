# Troubleshooting orchestrations and schedules

When a DOT Deck (`dot-agent-deck`) orchestration, a dispatched unit or a schedule does not start or stops moving, the error that `delegate`, `work-done`, `dispatch` or `schedule list` prints usually names the fix. Each entry below starts from that message; most apply to the TUI and the desktop app alike. For a running orchestration, start with `dot-agent-deck daemon status`, which lists each pane's orchestration role.

[Orchestration → When something goes wrong](orchestration.md#when-something-goes-wrong) has the entries for role, worker and report problems inside a running orchestration (`reached no worker for role(s)`, a role card that says "Exited", a report that went to another file). Logs and daemon restarts are in [Troubleshooting](troubleshooting.md); deck message delivery is in [Troubleshooting agent input and messages](troubleshooting-messages.md).

## An orchestration is not approved

A schedule, `dispatch`, `delegate`, `pane restart` or `pane spawn` fails with, or `schedule list` shows, a message such as:

```text
orchestration 'team' of project /home/you/code/demo changed since you approved it (roles: coder (changed)), so nothing from it was started. Its approval was requested in the deck: the user can review it in the dot-agent-deck TUI or desktop app attached to this deck. You will get a dot-agent-deck notice in your inbox when the user approves or declines it: wait for that notice rather than retrying, and once it says approved, run the same command again to start it. Or approve it from a terminal outside the deck with: dot-agent-deck trust approve /home/you/code/demo --orchestration team
```

The deck runs an orchestration's commands and prompts only after you have approved them as the project's `.dot-agent-deck.toml` now reads. When it refuses such work, it opens **Review project commands** in the TUI and the desktop app attached to it: approve there, and an agent that was refused is told to retry ([Answering the deck's request](project-trust.md#answering-the-decks-request)). A schedule's message says `Once it is approved, the same attempt, retried, starts it.` instead of the sentence about a notice.

- **From a terminal:** run the `dot-agent-deck trust approve …` command in the message outside the deck, read what it prints, and answer `y`.
- **`the user declined it in the deck`:** you denied that review; approve from the New Agent form or with the command.
- **The review comes back in every worktree of a repository:** give the orchestration a `name`.

In the TUI the same check decides whether the orchestrator gets its instructions again after its conversation is compacted or cleared: when it is not approved as its file now reads, the status line says `its instructions were not sent to its coordinator again` and names the same command ([Approving Project Commands](project-trust.md#an-orchestrators-instructions-after-compaction-or-clear)).

## "DOT_AGENT_DECK_PANE_ID environment variable not set"

`delegate`, `work-done`, `dispatch`, `pane spawn` or `pane restart` exits 1 with:

```text
Error: DOT_AGENT_DECK_PANE_ID environment variable not set.
This command should be run from within a dot-agent-deck managed pane.
```

These commands act for the pane they run in, and the deck sets that variable only in panes it starts. Run the command from the orchestrator, worker or dispatcher pane it belongs to, not from a separate terminal. If an agent's own shell reports it, its launcher (a script, `env -i`, a container) dropped the deck's environment: pass the `DOT_AGENT_DECK_*` variables through.

## `work-done`, `dispatch` or `delegate` fails with "refused: … hook capability token"

A command an agent runs to talk to the daemon fails, for example:

```text
Error: the daemon did not accept this work-done report: refused: this pane was issued a hook capability token and the message presented none. The usual cause is that the `dot-agent-deck` binary invoked in this pane is older than the daemon that spawned it; set DOT_AGENT_DECK_HOOK_PROVENANCE=warn on the daemon to accept it anyway. [missing_token]
```

The daemon gives each agent it starts a token in that pane's environment, and these commands present it: `delegate`, `work-done`, `dispatch` (including `--list-targets`), `pane spawn`, `pane restart`, `inbox list`, `inbox fetch` and `ack` (`ack` reports a token refusal on stderr as `Could not confirm receipt with the deck (the deck refused it: …)` and still exits 0; it exits non-zero only for an id the deck has no message under for this agent). The daemon refuses one that names a token-bearing pane without that pane's token. The bracketed code says which case you have:

| Code | Message | Cause | Fix |
| --- | --- | --- | --- |
| `missing_token` | `…the message presented none…` | The `dot-agent-deck` the pane runs is older than the daemon, usually because the daemon was started from a different build than the one on the pane's `PATH`. | Make the two the same build: [recycle the daemon](troubleshooting.md#recycling-the-daemon) from the binary on your `PATH`. |
| `unknown_token` or `malformed_token` | `…is not one this daemon issued…` | The agent outlived the daemon that started it (a `daemon stop`, a version restart, a crash). | Restart that agent. It has also lost its orchestration role ([An orchestration stops being able to delegate](#an-orchestration-stops-being-able-to-delegate-the-daemon-holds-no-orchestration-role-for-pane-)). |
| `token_names_another_pane` | `…was issued for a different pane…` | The message named a different pane from the one whose token it carried, for example because `DOT_AGENT_DECK_PANE_ID` was changed in that shell. | Run the command in the agent's own pane, with the environment the deck gave it. |

To keep a mixed install working for now, start the **daemon** with `DOT_AGENT_DECK_HOOK_PROVENANCE=warn`. It then accepts a message with no token, logging a warning naming the pane each time; it still refuses a token issued for another pane or by another daemon. Any other value, including a typo, leaves the check on.

```bash
dot-agent-deck daemon stop
DOT_AGENT_DECK_HOOK_PROVENANCE=warn dot-agent-deck
```

An accepted `work-done` or `dispatch` means the daemon admitted the message, not that the work behind it succeeded. A card that stops updating with a `refused a status event` line in the daemon log is the same check applied to status updates ([An agent's card stops updating](troubleshooting-agents.md#an-agents-card-stops-updating-and-the-daemon-log-says-refused-a-status-event)).

## An orchestration stops being able to delegate: "the daemon holds no orchestration role for pane …"

An orchestrator that has been delegating cannot any more. Its `dot-agent-deck delegate` fails with:

```text
Error: delegate from pane sched-issue-work-17-r0 failed: the daemon holds no orchestration role for pane sched-issue-work-17-r0, so this action was routed nowhere. Only a pane spawned as part of an orchestration can delegate.
```

The pane is still running and its card keeps updating. The daemon holds orchestration roles in memory only, so a daemon restart (`daemon stop --force`, a version restart, a crash) loses them. An agent that survives the restart keeps working and reporting status, but can no longer delegate or be delegated to. A team the deck brings back after the restart is registered again and delegates as before ([Interrupted Work → Teams after a restart](interrupted-work.md#teams-after-a-restart)); this is about an agent that kept running through it.

In the TUI, an affected card shows `orphaned` in its title and an `Orphaned — delegation unavailable` row, once the new daemon hears from that agent. The desktop app does not show this marker; use `dot-agent-deck daemon status`, where the pane has no orchestration role.

There is no in-place recovery: close the orphaned panes and start the orchestration again ([Orchestration](orchestration.md)). To avoid it, let an orchestration finish before restarting the daemon. `daemon stop` refuses while roles are live that would not come back with their conversation or whose agent has exited, and a daemon from a deck version that does not bring teams back refuses while any role is live, listing them:

```text
daemon holds 2 live orchestration role(s):
  sched-issue-work-17-r0 orchestrator (orchestrator) [issue-work]
  sched-issue-work-17-r1 coder [issue-work]
stopping the daemon deletes these registrations for good — they are held in memory only, so any agent that survives the restart keeps running but can never delegate again
pass --force to stop anyway
```

Treat `--force` at that point as abandoning those runs.

## `work-done` is refused, pending or unconfirmed

`work-done` prints why when it did not report, or when it cannot tell whether it did. A refusal or a pending answer means the deck accepted no new report from that attempt; an unconfirmed answer means the report may have been accepted:

| Message | What happened | What to do |
|---|---|---|
| `Error: this deck daemon did not confirm it supports task work-done reports; nothing was reported.` | The deck daemon is older than the `dot-agent-deck` the agent ran. | Restart the deck daemon on this release ([Recycling the daemon](troubleshooting.md#recycling-the-daemon)), or run `work-done` with the `dot-agent-deck` the daemon runs. |
| `Error: nothing was reported: the deck does not know task <id> …` | The id is not one of this agent's tasks: mistyped, another worker's, or a task the deck reported long ago and no longer remembers. | Check the id in the task's instructions. |
| `Error: nothing was reported: task <id> was replaced by task <id> …` | The orchestrator replaced the task with `delegate --supersede`. | Report the newer task with its id, if your work answers it. |
| `Error: nothing was reported: task <id> ended before this report was taken …` | The agent the task was delegated to exited or was closed first; the orchestrator was told. | Nothing; the orchestrator decides what happens to the task. |
| `Error: nothing new was reported: an earlier work-done for this task is still being saved. …` | The same report is still being saved, or this agent has another report in progress. | Run the same command again in a moment; it is answered with that report's result. |
| `Error: nothing was reported: the deck cannot keep this report: its saved-results store is full …` | See [Saved results and reports](#saved-results-and-reports). | Remove saved files you no longer need. |
| `Error: nothing was reported: the deck could not save this report (…)` | Writing the report's file failed. | Fix what the message names, then run the same command again. |
| `Error: nothing was reported: this unit already reported and then sent 20 updates to that report …` | A dispatched unit already sent the most updates to its report it may send. | Nothing new reaches the dispatcher from this unit; the earlier report and its updates stand. Put anything else in the unit's worktree or its pull request. |
| `This unit already reported that it finished; this different report was NOT delivered …` | The deck daemon running the unit is older than the `dot-agent-deck` the agent ran, and takes no updates to a report. | Restart the deck daemon on this release ([Recycling the daemon](troubleshooting.md#recycling-the-daemon)) to send updates. |
| `The report may have been accepted; its result is unconfirmed.` | The report was sent and no answer came back. | With `--task-id` or `--done`, run the same command again: a repeat is answered with the first result and is not reported twice. With neither, check with the orchestrator first: a repeat would be a second note. |
| `Error: nothing was reported: the deck daemon hit an internal error and has stopped taking reports …` | See [The deck stopped taking reports or dispatches](#the-deck-stopped-taking-reports-or-dispatches). | Restart the deck daemon, after reading what a restart costs there: `daemon stop` refuses while orchestration roles that would not come back with their conversation are live. |

A `work-done` without `--task-id` is not refused for want of one: it reaches the orchestrator as a note that completes no task, and the worker still owes the report for its task.

## Saved results and reports

The deck saves each worker report it accepts, and each dispatch's start and failure message, so it is still there when the agent that should read it has gone: a report whose orchestrator or dispatcher is no longer running is kept instead of being handed to whoever took over its pane.

- **Read it:** [Interrupted Work](interrupted-work.md) lists such a report with the work that sent it, and the TUI, the desktop app and `dot-agent-deck interrupted show <id>` show its text. `work-done` prints the report's id when it saves one.
- **Where the files are:** `retained-reports/` in the deck's state directory (`$XDG_STATE_HOME/dot-agent-deck`, else `~/.local/state/dot-agent-deck`, or `DOT_AGENT_DECK_STATE_DIR` when it is set), named `r-` followed by the report's id. The directory and its files are readable by your user only; another program running as you, your agents included, can still read and write them.
- **How long they stay:** the deck removes a file 24 hours after its recipient acknowledged the message, and 7 days after the message could not be delivered.
- **How much fits:** by default 256 MiB and 4096 files; [Daemon behaviour](configuration-environment.md#daemon-behaviour) has the settings that change those limits.

When the store is full, `dispatch` is refused with `the deck cannot keep this dispatch's result: its saved-results store is full (<dir>)` or `… holds the most reports it keeps (<n> files, <dir>)`, and nothing is started; `work-done` is refused the same way, and nothing is reported. Remove files you no longer need from the named directory: the deck notices the room within the hour, or when it next starts.

When the deck cannot write a dispatch's start or failure message to a file, it holds that message in memory, says so in the message itself (`The deck could not save this result to disk; it is held in memory until the deck restarts.`) and tries to save it again. A deck restart loses a message held only in memory. A worker's report whose file cannot be written is refused instead, so `work-done` says nothing was reported.

## The deck stopped taking reports or dispatches

`dispatch` is refused with `the deck cannot keep this dispatch's result: the deck daemon hit an internal error and has stopped recording results`, and `work-done` with `the deck daemon hit an internal error and has stopped taking reports`. The daemon hit an internal error while recording a report or a result, so it refuses new ones rather than risk losing them. A `work-done` sent when the error happened may print that its result is unconfirmed. The daemon's log ([Enabling Debug Logs](troubleshooting.md#enabling-debug-logs)) names the error. Agents that are already running keep working.

Restarting the deck daemon clears it. Before you do, know what a restart costs:

- A message the deck holds only in memory, because its file could not be written, is lost. Reports and results already saved are kept in [the saved-results directory](#saved-results-and-reports), and the restarted daemon lists the reports nobody received in [Interrupted work](interrupted-work.md#reports-nobody-received), where you can read them; it does not hand them to an agent that took the recipient's place.
- Orchestration roles are held in memory only. `daemon stop` refuses while any are live that would not come back with their conversation, and lists them ([An orchestration stops being able to delegate](#an-orchestration-stops-being-able-to-delegate-the-daemon-holds-no-orchestration-role-for-pane-)); `--force` stops it anyway and leaves those orchestrations unable to delegate. Let them finish first when you can.

## A schedule does not run, or opens the wrong thing

Nothing opens at the scheduled time, or a run opens the whole team instead of one agent (or the reverse). Apart from a [run refused as not approved](scheduled-tasks.md#runs-refused-as-not-approved), which asks for approval in both clients and shows as `refused` in the TUI's Schedules manager and in `schedule list`, schedule problems are not shown in either client; the daemon writes them as `[scheduler]` lines to its output:

```bash
grep '\[scheduler\]' ~/.local/state/dot-agent-deck/daemon.log | tail -20
```

Also check the day-of-week field: numeric days count from `1` = Sunday, so `1-5` means Sunday to Thursday; write `MON-FRI` for Monday to Friday instead. [Schedules › When a schedule does not run](scheduled-tasks.md#when-a-schedule-does-not-run) maps each symptom and log line to its fix, and [An orchestration is not approved](#an-orchestration-is-not-approved) covers a schedule refused because its orchestration changed.
