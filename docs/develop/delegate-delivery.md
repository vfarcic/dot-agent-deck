# Delegate delivery

Delegated tasks now use the per-agent inbox described in [Agent messaging](agent-messaging.md). A task is queued for the selected worker generation, fetched by its integration and acknowledged on that agent's receipt signal. The task-file pointer can be inside the message body; it is not typed into the worker's composer.

The inbox id replaces the old delivery id for acknowledgement and dedup. A hook event from an unrelated turn does not settle pending work. Redelivery preserves the message id, follows the receipt attempt model's possession, lapse and retry rules, and leaves the worker process running. The attempt model still uses `InboxLimits::ack_wait` and `max_deliver`, but a fetched message has no store-level ack-wait deadline; see [Receipt timing and retry bounds](agent-messaging.md#receipt-timing-and-retry-bounds). A recipient exit makes its bound messages undeliverable rather than moving them silently to a successor.

Which delegated task a report completes is no longer inferred: `work-done --task-id <id>` names it, `--done` is a terminal report and cannot be combined with `--task-id`, and a `work-done` with neither is a note to the orchestrator that completes no task. See [Task-scoped completion](agent-messaging.md#task-scoped-completion-prd-1666-part-3-round-5).

The former echo-gated Enter, screen-based probe → grace → retype loop and provisional prompt confirmation are removed. Human typing and the guarded fixed doorbell remain PTY input. The doorbell guards and per-agent acknowledgement table live in the new guide.

## Detail moved from the user page (issue #2664)

Issue #2664 trimmed `docs/orchestration.md` and moved its delegation reference to [Delegation and messages](../orchestration-delegation.md). These details were on the user page and are kept here:

- **How long a repeated `work-done` is answered from memory.** A repeat of a report with the same `--task-id` is answered with the first result while the deck still remembers the task: up to 256 settled tasks per orchestration instance by default (`src/report_recovery.rs`, the per-instance ceiling), and a daemon-wide ceiling of 4096 settled tasks can evict an instance's history earlier, until the daemon restarts (the task ledger's tombstone bound, [Delegated-task retirement](agent-messaging.md#delegated-task-retirement)). The user page says "up to 256 recent tasks per orchestration by default, fewer when the deck as a whole is remembering many, and forgets them when the daemon restarts".
- **The role-start spacing in full.** When the orchestrator hands tasks to several `clear = true` workers at once, the deck starts their fresh agents one at a time, at least 3 seconds apart. A worker given a task with no other worker starting just before it starts at once; of three handed tasks together, the second starts at least 3 seconds after the first and the third at least 3 seconds after the second, plus however long each one's previous agent takes to stop. The spacing applies across every orchestration on the daemon because they share the provider account. `DOT_AGENT_DECK_ROLE_START_SPACING_MS` changes it, `0` turns it off.
