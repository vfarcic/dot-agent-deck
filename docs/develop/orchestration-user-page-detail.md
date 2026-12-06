# Orchestration user pages: detail moved out in the second trim

The issue #2664 second trim cut the published orchestration pages (`docs/orchestration*.md`, `docs/project-trust.md`, `docs/idle-workers-and-notifications.md`) to what a user does, sees and configures. Most of what it removed was already recorded under `docs/develop/` (delivery and the doorbell in [agent-messaging.md](agent-messaging.md), [doorbell-admission.md](doorbell-admission.md) and [draft-deferral.md](draft-deferral.md); approvals in [project-trust.md](project-trust.md); worker reports in [worker-reports.md](worker-reports.md)). This page keeps the behaviour the user pages described that those pages did not. The pre-trim pages are in git history.

## Generate / Update config (from `docs/orchestration.md`, "Quick setup")

- Both clients notice within a few seconds when `.dot-agent-deck.toml` appears or goes away, and switch the control between **Generate** and **Update** (desktop **Update config** on the agent's row as `Update config with <name>` and in the pane header; TUI footer `[Update g]`). The dialog is titled **Generate .dot-agent-deck.toml** or **Update .dot-agent-deck.toml**.
- When the deck cannot tell whether the file exists (for example a network drive that stopped answering), the control reads **Generate**, and the dialog asks the agent to check for the file and create it, or propose updates if it exists.
- In the desktop app, pressing **No** while the dialog says `Sending…` closes it but does not take the request back.
- Whichever word the control showed, an existing file is read first and the agent proposes changes. A symlinked `.dot-agent-deck.toml` is edited through the link; a dangling link makes the agent say so and write nothing.
- `Failed to send config prompt: <reason>` covers an agent that exited, another agent replacing it in the pane, or a daemon that does not know the agent's directory; nothing goes to another agent.

## Files under `.dot-agent-deck/` (from `docs/orchestration.md`, "Files the deck writes")

- The age-based clean-up (`DOT_AGENT_DECK_COORDINATION_RETENTION_DAYS`, default 14) runs when an orchestrator context is written and spares `inbox-message-*.md`, `dispatch-task-*.md`, `handoff-*.md` and dot-files. The full rule is on the user page `docs/configuration-environment.md`.
- A long message's file stays while the message waits; a delegated task's file stays until `work-done`, a newer task or the worker's exit. After that it is kept about a day; under pressure the oldest go sooner, never within an hour of receipt or the task ending. A restart counts from receipt, and a file still needed at shutdown is kept about a day from the restart. Both clients follow the same schedule.
- When the daemon log shows `failed to write work-done summary`, `work-done-<role>.md` is from an earlier task, and the orchestrator receives the report inline on one line without its Markdown.

## Orchestrator re-briefing (from `docs/orchestration.md` and `docs/project-trust.md`)

- For a TUI `Ctrl+n` orchestration the TUI sends the re-brief only while a TUI is attached; with none attached nothing is sent. A Pi orchestrator is briefed only at start.
- The TUI reads the task from that orchestration's own `orchestrator-context-<id>.md`. It sends the brief without a task (`instructions re-sent to its coordinator without a task (this tab does not know its context file)`) for an orchestration reopened after detaching, opened in a second TUI, or whose context file was deleted (by hand or by the 14-day clean-up).
- An approved change that only edits role text is what the orchestrator gets; a change that adds, removes, renames or reorders roles, or moves `start`, makes the status line say `its roles changed since it was opened. Open it again to use the new roles.`

## Delegation (from `docs/orchestration-delegation.md`)

- A repeated `work-done` with the same `--task-id` gets the first result back while the deck remembers the task: up to 256 recent tasks per orchestration by default, fewer when the deck as a whole remembers many, and none after a daemon restart.
- `ack` answers `unknown` and marks nothing delivered when the deck has not handed the message over, or has recorded that none of its hand-overs reached the agent; it exits non-zero for an unknown id, another agent's id, or one that can no longer be delivered. Outside a deck pane it prints a message and exits 0.
- A daemon older than the CLI names no pane in `Delegated …`, and prints nothing for a task accepted for every role.
- If the orchestrator's agent was replaced since it delegated, the new orchestrator is not blocked by the old one's tasks; `delegate` says which task it superseded.
- `roles --folder` lists only the agents `inbox send --folder` would choose between when `roles` runs on the deck's machine. `roles` exits 1 when the daemon answers with an error.
- `inbox send` offers a reply command only after checking it reaches the sender (or the sender's orchestrator, for a worker); folder names the deck does not display, or too long to show, get none.

## Delivery (from `docs/orchestration-delivery.md`)

- Antigravity: once something was typed into its pane, messages wait until a prompt is sent with Enter and nothing typed after it. Answering a prompt or dialog (folder trust included) with one key (its number, Enter or Esc, after arrows) does not count as typing if nothing follows it and the box was empty; a letter, a paste or any later key does. A turn that ends in an error hands nothing over.
- The held list: in the TUI after the tabs in the tab bar (shortening tab names), or on the dashboard's title row when only the Dashboard tab is open; in the desktop app in the top bar on the deck and the agent dashboard, across every daemon shown. More than three held agents show as a count. When a daemon stops answering, the desktop app greys an open agent's last report and stops naming it.
- `Messages can't reach this agent` clears once one of the agent's requests is accepted or the agent exits; each orchestrator with a task waiting for it gets one `worker cannot take its messages` message.

## Approvals (from `docs/project-trust.md`)

- Desktop: switching daemons while the review is open closes it and starts nothing; before **Approve and start** nothing is approved, after it the approval may already be recorded on the first daemon, and the app names the `trust revoke` command for that host. A spoken "approve" applies only to the review on screen when it was said.
- The request review's key guard: in the TUI it lasts until typing pauses.
- `trust approve` approves nothing when the file changes between printing and the answer, and says to run it again. `trust revoke` exits non-zero when there was nothing to revoke.
- A TUI restore approves and starts the roles that had a pane when the workspace was saved; the rest of the workspace is restored first, and an unanswered restore stays in the saved workspace.
- An older TUI against a current daemon opens the orchestration, but its agents' `delegate`, `pane restart`, `pane spawn` and `dispatch` are refused.
- Agent Profiles: when the save result is unknown (no answer, lost connection) the panel keeps the edits and offers **Reload**, then **Retry** if the reload cannot read the file; a file saved but not read back is re-read. **Write to this orchestration** also sets a role's `agent` when a saved command clearly belongs to one agent.
