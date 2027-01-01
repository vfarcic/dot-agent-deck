# Troubleshooting orchestrations and schedules

When a DOT Deck (`dot-agent-deck`) orchestration, a dispatched unit or a schedule does not start or stops moving, the error that `delegate`, `work-done`, `dispatch` or `schedule list` prints usually names the fix. Each entry below starts from that message, in the desktop app and the TUI alike; for a running orchestration, start with `dot-agent-deck daemon status`, which lists each pane's role.

Problems inside a running orchestration (`reached no worker for role(s)`, a role card that says "Exited") are in [Orchestration → When something goes wrong](orchestration.md#when-something-goes-wrong).

## An orchestration is not approved

A schedule, `dispatch`, `delegate`, `pane restart` or `pane spawn` fails, or `schedule list` shows, a message such as:

```text
orchestration 'team' of project /home/you/code/demo changed since you approved it (roles: coder (changed)), so nothing from it was started. Its approval was requested in the deck: … Or approve it from a terminal outside the deck with: dot-agent-deck trust approve /home/you/code/demo --orchestration team
```

The deck runs an orchestration's commands only once you approve the project's `.dot-agent-deck.toml` as it now reads. Approve in **Review project commands**, which opens in both clients (an agent that was refused is told to retry), or run the `dot-agent-deck trust approve …` command from the message in a terminal outside the deck and answer `y`. `the user declined it in the deck` means you denied the review: approve from the New Agent form or the command. If the review returns in every worktree, give the orchestration a `name`. [Approving Project Commands](project-trust.md#answering-the-decks-request) has the details.

## "DOT_AGENT_DECK_PANE_ID environment variable not set"

`delegate`, `work-done`, `dispatch`, `pane spawn` or `pane restart` exits 1 with:

```text
Error: DOT_AGENT_DECK_PANE_ID environment variable not set.
This command should be run from within a dot-agent-deck managed pane.
```

Run the command from the orchestrator, worker or dispatcher pane the deck started, not a separate terminal. If an agent's own shell reports it, its launcher (a script, `env -i`, a container) dropped the deck's `DOT_AGENT_DECK_*` variables: pass them through.

## `work-done`, `dispatch` or `delegate` fails with "refused: … hook capability token"

```text
Error: the daemon did not accept this work-done report: refused: this pane was issued a hook capability token and the message presented none. The usual cause is that the `dot-agent-deck` binary invoked in this pane is older than the daemon that spawned it; set DOT_AGENT_DECK_HOOK_PROVENANCE=warn on the daemon to accept it anyway. [missing_token]
```

The deck gives each agent it starts a token, which `delegate`, `work-done`, `dispatch`, `pane spawn`, `pane restart`, `inbox list`, `inbox fetch` and `ack` present. (`ack` reports a refusal on stderr as `Could not confirm receipt with the deck (the deck refused it: …)` and still exits 0.) The bracketed code says which case you have:

| Code | Cause | Fix |
| --- | --- | --- |
| `missing_token` | The `dot-agent-deck` the pane runs is older than the daemon. | [Recycle the daemon](troubleshooting.md#recycling-the-daemon) from the binary on your `PATH`. |
| `unknown_token` or `malformed_token` | The agent outlived the daemon that started it. | Restart that agent; it has also lost its role ([next section](#an-orchestration-stops-being-able-to-delegate-the-daemon-holds-no-orchestration-role-for-pane-)). |
| `token_names_another_pane` | `DOT_AGENT_DECK_PANE_ID` names another pane. | Run the command in the agent's own pane, with the environment the deck gave it. |

To keep a mixed install working meanwhile, start the daemon with `DOT_AGENT_DECK_HOOK_PROVENANCE=warn` (`dot-agent-deck daemon stop`, then `DOT_AGENT_DECK_HOOK_PROVENANCE=warn dot-agent-deck`): it accepts a message with no token, with a warning, and still refuses a wrong one.

## An orchestration stops being able to delegate: "the daemon holds no orchestration role for pane …"

```text
Error: delegate from pane sched-issue-work-17-r0 failed: the daemon holds no orchestration role for pane sched-issue-work-17-r0, so this action was routed nowhere. Only a pane spawned as part of an orchestration can delegate.
```

The daemon holds roles in memory, so a restart (`daemon stop --force`, a version restart, a crash) loses them for an agent that kept running through it: it still works and reports status, but cannot delegate or be delegated to. A team the deck brings back is registered again ([Teams after a restart](interrupted-work.md#teams-after-a-restart)). In the desktop app, `dot-agent-deck daemon status` shows no role for the pane; the TUI marks the card `orphaned` with `Orphaned — delegation unavailable`.

Close the orphaned panes and start the orchestration again. To avoid it, let orchestrations finish before restarting the daemon: `daemon stop` refuses while such roles are live, listing them (`daemon holds 2 live orchestration role(s):` … `pass --force to stop anyway`), and `--force` abandons those runs.

## `work-done` is refused, pending or unconfirmed

| Message | What to do |
|---|---|
| `Error: this deck daemon did not confirm in time that it takes task work-done reports; nothing was reported. …` | The daemon is busy: run the same command again. If it keeps happening, treat it as the next row. |
| `Error: this deck daemon did not confirm it supports task work-done reports; nothing was reported.` | The daemon is older than the agent's `dot-agent-deck`: [recycle it](troubleshooting.md#recycling-the-daemon), or run the daemon's `dot-agent-deck`. |
| `Error: nothing was reported: the deck does not know task <id> …` | Check the id in the task's instructions. |
| `Error: nothing was reported: task <id> was replaced by task <id> …` | Report the newer task, if your work answers it. |
| `Error: nothing was reported: task <id> ended before this report was taken …` | Nothing; the orchestrator was told. |
| `Error: nothing new was reported: an earlier work-done for this task is still being saved. …` | Run the same command again in a moment. |
| `Error: nothing was reported: the deck cannot keep this report: its saved-results store is full …` | Remove saved files ([Saved results and reports](#saved-results-and-reports)). |
| `Error: nothing was reported: the deck could not save this report (…)` | Fix what it names, then run it again. |
| `Error: nothing was reported: this unit already reported and then sent 20 updates to that report …` | Nothing more reaches the dispatcher; put it in the worktree or pull request. |
| `This unit already reported that it finished; this different report was NOT delivered …` | The daemon is older and takes no updates: recycle it. |
| `The report may have been accepted; its result is unconfirmed.` | With `--task-id` or `--done`, run it again (a repeat is not reported twice); otherwise ask the orchestrator first. |
| `Error: nothing was reported: the deck daemon hit an internal error and has stopped taking reports …` | See [The deck stopped taking reports or dispatches](#the-deck-stopped-taking-reports-or-dispatches). |

## Saved results and reports

The deck saves each worker report it accepts, and each dispatch's start and failure message, so a report whose orchestrator or dispatcher has gone is kept rather than handed to whoever took over its pane.

- **Read it:** [Interrupted Work](interrupted-work.md) lists it, and both clients and `dot-agent-deck interrupted show <id>` show its text. `work-done` prints the id.
- **Where the files are:** `retained-reports/` in the state directory (`~/.local/state/dot-agent-deck`, `$XDG_STATE_HOME/dot-agent-deck`, or `DOT_AGENT_DECK_STATE_DIR`), named `r-<id>`, readable by your user only.
- **How long they stay:** 24 hours after the recipient acknowledged it, 7 days after it could not be delivered.
- **How much fits:** 256 MiB and 4096 files by default ([Daemon behaviour](configuration-environment.md#daemon-behaviour)).

When the store is full, `dispatch` is refused with `the deck cannot keep this dispatch's result: its saved-results store is full (<dir>)` or `… holds the most reports it keeps (<n> files, <dir>)`, and `work-done` likewise. Remove files from that directory; the deck notices within the hour. A dispatch message that cannot be written says `The deck could not save this result to disk; it is held in memory until the deck restarts.`

## The deck stopped taking reports or dispatches

`dispatch` is refused with `the deck cannot keep this dispatch's result: the deck daemon hit an internal error and has stopped recording results`, and `work-done` with `the deck daemon hit an internal error and has stopped taking reports`. The daemon's log ([Enabling Debug Logs](troubleshooting.md#enabling-debug-logs)) names the error; running agents keep working.

Restarting the daemon clears it, at a cost: results held only in memory are lost (saved ones stay, listed in [Reports nobody received](interrupted-work.md#reports-nobody-received)), and `daemon stop` refuses while orchestration roles that would not come back are live; `--force` leaves those orchestrations unable to delegate.

## A schedule does not run, or opens the wrong thing

Apart from a [run refused as not approved](scheduled-tasks.md#runs-refused-as-not-approved), which shows as `refused` in `schedule list` and the TUI's Schedules manager, schedule problems appear only as `[scheduler]` lines in the daemon's output:

```bash
grep '\[scheduler\]' ~/.local/state/dot-agent-deck/daemon.log | tail -20
```

Check the day-of-week field: numeric days count from `1` = Sunday, so `1-5` means Sunday to Thursday. Write `MON-FRI` for Monday to Friday. [When a schedule does not run](scheduled-tasks.md#when-a-schedule-does-not-run) maps each symptom and log line to its fix.
