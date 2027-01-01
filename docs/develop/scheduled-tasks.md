# Scheduled tasks: design notes

Maintainer notes on schedules (PRD #127). The user-facing behaviour and the full reference are in [`docs/scheduled-tasks.md`](../scheduled-tasks.md); this page keeps the reasoning that was removed from it when the published docs were rewritten for the user's agent (PRD #1419).

## Why tab reuse is the default

The expected access pattern is a notification first and a look at the deck later, so one tab per schedule that each run overwrites ("one weather tab, ever") suits most schedules. `new_tab_per_fire = true` exists for the case where a history of runs matters. The reuse registry (`spawn::ReuseRegistry`) is daemon memory keyed by task name, which is why a restart makes the next run open a new tab and why renaming a schedule is forbidden (it would orphan the reused tab).

Reuse is gated on the delivery pane's live agent being one the task spawned (issue #617), so an agent restarted in place in that pane is not reused. The next run opens a fresh tab instead: an extra tab is the safe direction compared with submitting a scheduled prompt into a process that never ran this task. A consequence the user page states: while a reused tab is alive, a changed `working_dir` or `command` does not take effect, because `decide_reuse` compares only the target's kind (single vs. named orchestration), and only when a `shape` resolved one.

## Why `command` is required on a plain schedule

There is no `$SHELL` fallback for a scheduled task (a user decision in PRD #127's follow-up): a bare shell cannot act on the prompt. The loader rejects a missing or blank `command`, and `schedule add` refuses to write one.

## Why `shape` exists (issue #835)

Before it, the shape was derivable only from `working_dir`'s config, so a schedule pointed at a repository defining `[[orchestrations]]` fired the whole team and silently ignored its own `command`, with no way to say "one agent, here". The value is resolved at fire time, not at registration, because the target directory's config can change between authoring and a run months later. An unresolvable shape abandons the run rather than falling back to the config-derived target, since a silent fallback would reproduce the defect the field removes.

## Local time, missed runs, catch-up

Cron is evaluated in `chrono::Local`; a per-schedule time zone was deferred until demand appears (PRD #127 Open Q2), and the DST skip/double-run is the accepted trade-off. A run in an hour that repeats fires in both passes, and `next_fire` reports the earliest instant at which the firing loop will run the schedule (issue #3129). The firing loop evaluates every whole second since its last wake-up, capped at 60 seconds (`MAX_CATCHUP_SECONDS`), so a brief stall does not drop a run but resuming from a long suspend does not replay hours of runs. Runs that fell due while the daemon was down are deliberately not made up.

## Where failures are reported

Every scheduler failure goes through the `scheduler::Notifier` seam, whose only production implementation is `StderrNotifier`: `[scheduler] …` lines on the daemon's stderr, which a lazily spawned daemon appends to `<state_dir>/daemon.log`. PRD #126 was meant to supply a deck-visible notification channel behind the same trait; until then no schedule error reaches the TUI or the desktop app, and the user page says so.

## The desktop app and schedules

No schedule data reaches the desktop app: its types and snapshot carry no schedule field. The only schedule-derived value on the wire is `Scheduler::revision` (issue #887), one integer that lets a client notice that the daemon's project list may have changed (a schedule's `working_dir` seeds project enumeration) without leaking schedule contents. This is why the Schedules manager is TUI-only and the desktop app only offers the authoring chips.

## Scheduled issue dispatch was removed (issue #222)

PRD #120 shipped a scheduled issue dispatch: a `[scheduled_tasks.issue_dispatch]` table that, on each fire, cloned a GitHub repository, listed its open issues, created a worktree per issue and started an agent in each, claiming the issue on GitHub. The maintainer removed it on 2026-11-30, days after graduating its authoring option from the experimental flag (issue #193) (issue #222's decision comment): an agent told to check the issues and dispatch the work with `dot-agent-deck dispatch` gets the same result through the path every other unit takes, which is what this repository's `/issue-queue` skill does. The user page describes that recipe in the feature's place.

What remains of it on purpose: the loader recognises an entry that still carries the table and refuses it with an error naming the entry and saying the feature was removed (`issue_dispatch_removed` in `src/config.rs`), rather than letting serde drop the unknown table: an entry that also set a `command` would then load as an ordinary task and fire its per-issue template, such as `Work on issue {{issue_number}}`, as a plain prompt. The refusal goes through the ordinary malformed-entry path, so the entry is skipped and reported, and its siblings still load.

The same issue fixed scheduled fires that open an orchestration: they now compose the orchestrator's context the way `dispatch --orchestration` does, so the orchestrator is told its role, its team and the delegation protocol, with the task's prompt as its task. Before, the orchestrator received the bare prompt and worked alone.

## Taken off the user page in the second trim (issue #2664)

- A run due while the daemon restarts is not reported as failed: if the restart is called off the run goes ahead, otherwise it is skipped and the next run happens on the new daemon.
- An orchestration run's name takes the next free number (`team · my-repo · 2`) also when another schedule's run of the same orchestration occupies the directory; a run is never skipped because of its name.
- Without a `shape`, a `.dot-agent-deck.toml` that does not parse counts as no file. A `shape` value other than the three forms, or `orchestration:` with an empty name, makes the entry invalid.
- The authoring agent offers to try the prompt in its own session first, and tells you when its pane can be closed.
