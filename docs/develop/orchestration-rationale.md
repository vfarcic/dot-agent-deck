# Orchestration and dispatcher mode: rationale moved out of the user docs

> **Developer / maintainer reference.** Not published. PRD #1419 rewrote `docs/orchestration.md`, `docs/idle-workers-and-notifications.md` and `docs/dispatcher-mode.md` for the user's agent as reader (Decision 3: design rationale, mechanisms and project history come out of the user pages). The material below was on those pages and was not already recorded elsewhere under `docs/develop/`; it is kept here rather than deleted. Mechanism-level detail for the same features lives in [`delegate-delivery.md`](delegate-delivery.md), [`delegate-readiness.md`](delegate-readiness.md), [`draft-deferral.md`](draft-deferral.md), [`worker-reports.md`](worker-reports.md) and [`dispatcher-mode.md`](dispatcher-mode.md).

## Why orchestrations work (from `docs/orchestration.md`, "Why orchestrations work")

An agent reviewing its own code is like a developer reviewing their own PR: the same assumptions and the same blind spots. Running the reviewer as a separate agent, in a fresh session and on a different model if you like, gives an independent second opinion.

Each role also gets a single focused brief instead of juggling several concerns, and starts from only the context the orchestrator hands it, instead of a long conversation full of unrelated error traces and tool output.

The cost is time: a chain of agents is slower than a single run. Since the user is not watching it, that rarely matters.

The page also carried this diagram of one common pipeline shape (Mermaid, which the raw-Markdown site does not render):

```mermaid
flowchart TD
    User(["User / PRD"])
    Orch[["Orchestrator"]]
    Coder["Coder"]
    Reviewer["Reviewer"]
    Auditor["Auditor"]
    Release["Release"]
    PR(["Merged PR"])

    User -->|task| Orch
    Orch -->|delegate| Coder
    Coder -->|work-done| Orch
    Orch -->|delegate| Reviewer
    Orch -->|delegate| Auditor
    Reviewer -->|work-done| Orch
    Auditor -->|work-done| Orch
    Orch -.->|re-delegate| Coder
    Orch -->|delegate| Release
    Release -->|work-done| PR
```

## Why a Codex worker is never re-typed (from "A lost task is re-sent into the same worker")

The deck cannot always tell whether Codex took a task, so typing a second copy could start the same work twice. A role whose agent the deck cannot identify gets no re-send for the same reason: the deck cannot hear such a worker start, so every re-send could be a duplicate.

## The readiness-buffer override (from "What `clear` does to delivery")

The user page used to ask users whose machines need more than a second of `DOT_AGENT_DECK_DELEGATE_READINESS_BUFFER_MS` to open an issue, to help tune the default. That request was a project ask rather than user guidance. PRD #1666 removed the buffer and its override with the typed delivery, so there is no default left to tune.

## Pane ids in worker reports (from `docs/idle-workers-and-notifications.md`)

The exited, never-came-up, respawn-failed and blocked reports name the worker by pane id rather than by role. The pane id can include the orchestration's name from the project configuration, in a sanitised form; issue #1380 tracks that.

## Dispatcher mode: why it exists and why it asks (from `docs/dispatcher-mode.md`)

Without dispatcher mode, starting parallel work means doing it by hand: create a git worktree, open a pane in it, launch an agent, paste the task, and repeat per line of work. Dispatcher mode is that chore, asked for in a sentence.

The shape of a unit (one agent or a team) is the user's call, not the agent's, so the dispatcher asks rather than guessing, once per unit. The mixed batch is where a single question goes wrong: a ten-line fix and an audit of every call site are not the same shape of work, and answering for the first should not quietly decide the rest. Naming an orchestration the project does not define is an error, not a silent fallback to something the user did not choose.

The `UNTRUSTED-…` markers around a unit's name and report are addressed to the dispatcher, not to the user: the report was written by another agent working in a repository the dispatcher has tool access to, so the deck hands it over as data. The user page used to reassure the reader that "nobody is shouting at you".

A unit's worktree with uncommitted changes is kept on close because a leftover directory costs disk space while a deleted one costs work.

## Moved from `docs/orchestration.md` in the issue #2664 trim

Issue #2664 trimmed `docs/orchestration.md` and split it into [Orchestration](../orchestration.md), [Orchestration configuration](../orchestration-config.md), [Delegation and messages](../orchestration-delegation.md) and [Message delivery](../orchestration-delivery.md). The mechanism-level text went to [`agent-messaging.md`](agent-messaging.md) (delivery, per-agent wake table), [`draft-deferral.md`](draft-deferral.md) (input-box checks), [`doorbell-admission.md`](doorbell-admission.md) (the doorbell line) and [`delegate-delivery.md`](delegate-delivery.md) (task memory, role-start spacing). These pieces of rationale and history went here:

- **Why the role is re-sent after compaction or `/clear`.** Either can lose the orchestrator its role, and an orchestrator that has lost it can start doing the work itself instead of delegating it. The re-sent message reaches the orchestrator after the summary, and the orchestrator reads its role file again. After a `/clear`, only a Claude Code orchestrator gets the role again; re-sending it to a Devin orchestrator, after either event, was "not supported yet" when the page was trimmed. The user page now gives only the per-agent table and the manual reminder.
- **`orchestrator-context.md`.** Earlier versions of the deck kept a copy of the latest orchestrator context under that name in `.dot-agent-deck/`. It is no longer written or read, which is why the clean-up deletes it whatever its age, even with `DOT_AGENT_DECK_COORDINATION_RETENTION_DAYS=0`.
- **The doorbell's six bracketed letters** are drawn afresh each time so the deck can tell its own line from anything else on the screen (see [`doorbell-admission.md`](doorbell-admission.md#the-doorbell-lines-mechanics-moved-from-docsorchestrationmd-issue-2664)).
- **"A lost task is re-sent into the same worker".** That user-page heading was folded into [Message delivery → Long turns](../orchestration-delivery.md#long-turns) and [Delegation and messages → One task per worker at a time](../orchestration-delegation.md#one-task-per-worker-at-a-time); its full text is kept in [`agent-messaging.md`](agent-messaging.md#the-delivery-section-as-the-user-page-described-it-moved-from-docsorchestrationmd-issue-2664).

## This repository's own team: why its config and prompts say what they say

Moved out of `.dot-agent-deck.toml` by issue #3041. The prompts keep the instruction; the incident behind it is here.

- **Three orchestrations that share one definition (issue #705).** They let a contributor with credentials for one provider run the team, and let work go on when one provider's credits run out. `anthropic` and `GPT` use `extends` because issue #304 was closed over two hand-maintained lists that drifted until one was missing a mode the other had. `default = true` (issue #704) replaced "the first one in the file".
- **A provider outage is not committed.** `mixed` was flipped to Claude for every role twice when OpenAI credits ran out (2026-08-26/09-06, restored by #1024; 2026-09-13, restored by #1079). Each time it became a near-duplicate of `anthropic` and removed the cross-provider choice.
- **`agent` beside every `command` (issue #1243).** `devbox run <script>` hides the agent from the deck, so without it a card gets no agent from the config and a Codex role runs without the deck's wrapper. Until PRD #1666 replaced the readiness gate with the inbox, it also cost each delegation to a Codex, Pi or OpenCode role a 30-second wait.
- **On demand (issue #929).** `release` still carries `clear = false` from the time when that kept one agent across tasks. A role's `clear` does not apply to an on-demand instance, which is why the orchestrator prompt sends release's later steps to the same `release-<N>` by name.
- **Launchers for `GPT`.** Its roles have devbox scripts of their own because `oc-big` is `mixed`'s auditor, and a model change for `GPT` would otherwise change `mixed` too. The review and release scripts once ran other models than the implementers (`gpt-5.5` and `gpt-5.4-mini`); on 2026-12-26 all of them ran `gpt-6.1-sol`.
- **The test plan is not a gate.** An earlier prompt had the orchestrator show the plan to the user and stop. The merge confirmation is the one gate left.
- **Screenshots come from coder (issue #2514).** Release does not change code, so a scenario left for it is one the PR goes without: PR #2491, a desktop feature with new dialogs, opened with "None attached".
- **A thread is resolved, not just answered.** PR #1035 sat for a day with 14 green checks and all five findings fixed, because nobody had resolved the threads.
- **"Merge" means the whole path, and the status is four lines (issue #2095).** In two days the maintainer typed the merge procedure out by hand twelve times to agents waiting at a PR, and kept asking "is it still running?" and "what's the status?".
