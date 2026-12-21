# Telemetry Reference

Every span, attribute, event and log record DOT Deck (`dot-agent-deck`) sends to your OpenTelemetry backend once [telemetry](telemetry.md) is on, with the values each can take. Use it to write queries: filter and group by the attribute names below.

## Spans and runs

| Span | One per | Parent |
| --- | --- | --- |
| [`agent.run`](#agentrun) | agent run | none (a trace of its own), or the run of the agent it was started inside ([Agents started inside another agent](#agents-started-inside-another-agent)) |
| [`agent.status`](#agentstatus) | stretch of time the agent spent in one status | its run |
| [`agent.operation`](#agentoperation) | shell command the agent ran | its run |
| [`agent.ci`](#agentci) | stretch of time the run's pull request had CI checks running | its run |
| [`agent.handoff`](#agenthandoff) | task an orchestrator delegated | the orchestrator's run |
| [`agent.handoff.read`](#agenthandoffread) | report the orchestrator read | its `agent.handoff` |
| [`daemon.health`](#daemonhealth) | interval, about once a minute | none |

The daemon also sends its [warnings and errors as log records](#the-daemons-warnings-and-errors).

A run lasts from the agent's start in a pane until it exits, its pane closes, or the daemon shuts down. **A value the deck cannot determine is left out, not guessed or sent empty.** A run open when the daemon crashes sends no span.

**An `agent.run` span's `duration_ms` is how long the pane lived, not how long the agent worked.** For working time, sum the run's [`agent.status`](#agentstatus) spans whose `deck.status` is `thinking`, `working` or `compacting`.

## Resource attributes (on everything the deck sends)

| Attribute | Value |
| --- | --- |
| `service.name` | `dot-agent-deck`, or `OTEL_SERVICE_NAME` |
| `service.version` | The deck's version |
| `host.name` | The machine's hostname, which tells machines apart. |
| `deck.telemetry.schema_version` | `6`. It changes when an attribute's meaning changes (not when one is added); compare data within one version. |
| your own | Every pair from `OTEL_RESOURCE_ATTRIBUTES`. They cannot replace the four above. |

## `agent.run`

| Attribute | Value |
| --- | --- |
| `deck.run.id` | A unique id for this run. The agent's own telemetry carries it too ([Agents' own telemetry](telemetry.md#agents-own-telemetry)). |
| `deck.pane.id` | The pane the agent ran in. |
| `deck.run.parent_id` | For an agent started inside another agent's terminal, the `deck.run.id` of that agent's run. Absent for the agent a pane started. |
| `deck.agent` | `claude`, `opencode`, `codex`, `pi`, `devin`, `agy` (Antigravity), or `none`. A run started by a launcher script or shell takes the agent its hooks report. |
| `deck.agent.source` | `spawn` when the deck knew the agent at start, `hook` when its hooks told it. Absent when the run stayed `none`. |
| `deck.role` | The orchestration role. |
| `deck.orchestration.name` | The orchestration's name. |
| `deck.orchestration.id` | That run of the orchestration, the same for every role in it. |
| `deck.orchestrator` | `true` for the orchestrator, `false` for other roles. |
| `deck.instructions.commit` | The commit that last changed `CLAUDE.md`, `AGENTS.md` or Markdown under `.claude/skills`, to compare runs across an instructions change. |
| `vcs.repository.name` | The last part of the `origin` remote (`dot-agent-deck` for `git@github.com:vfarcic/dot-agent-deck.git`). The URL is not sent. |
| `vcs.ref.head.name` | The branch checked out when the run started, such as `agent/dispatch-fix-login`. Sent as written, so it can carry private text ([What is never sent](telemetry.md#what-is-never-sent)). |
| `deck.pr.number` | The last pull request the agent's branch had (the card's badge), kept after it merged. |
| `deck.pr.numbers` | Every pull request the run saw, in order, with a `,` around each: `,2054,2056,`. Filter on `deck.pr.numbers contains ,2054,`, commas included, so `#20541` does not match. At most 32. |
| `deck.dispatch.name` | For a run started by `dot-agent-deck dispatch`, the unit's name as given. |
| `deck.work.id` | The piece of work the run belongs to, shared by an agent restarted in its pane, every role of an orchestration, every agent of a dispatched unit, and a scheduled fire's agent. `GROUP BY deck.work.id` to see what it spent. |
| `deck.run.end_reason` | Why the run ended: `exited` (the agent exited by itself), `closed` (its pane was closed, or the deck stopped the agent, for example to restart it), `daemon_shutdown` (the daemon shut down), or `unknown`. |
| `deck.run.exit_code` | The exit status of an agent or command that exited by itself. |
| `deck.status_changes.count` | Status changes in the run. |
| `deck.interventions.count` | Times you stepped in (`deck.intervention` events). |
| `deck.operations.count` | Shell commands the agent ran. |
| `deck.skills.count` | Skills the agent loaded; `0` for an agent whose skills the deck cannot see. |
| `deck.ci.rounds.count` | Times the pull request's checks went from running to a result while this run watched. Do not add these up across runs; count the pull request's `agent.ci` spans instead. |
| `deck.ci.failures.count` | How many of those ended failing. |
| `deck.handoffs.uncorrelated.count` | Reports the run received from `work-done` without a task id. |

The run also carries [what it used and how it ended](#what-a-run-used-and-how-it-ended).

### Agents started inside another agent

When an agent in a pane starts another agent in its own terminal, for example Claude Code running `codex exec` or `claude -p` through its shell tool, the deck gives that agent a run of its own: its own `agent.run` span, with its own `deck.run.id`, its own `deck.agent`, `deck.run.parent_id` naming the run it was started in, and that run's span as its parent, in the same trace. **What it used is counted in its own run and not in the pane's**, its tokens and cost and, with the [resource collector](telemetry-resources.md) on, its processes' CPU and memory, so adding up runs does not count it twice. The exception is a run's cgroup figures (`deck.run.cgroup.*`), which still include every agent started inside it. Group by `deck.run.parent_id` to see what an agent spent on the agents it started.

The nested run carries the pane's `deck.pane.id`, `deck.work.id` and `deck.agent.id`, and for an orchestration role the pane's `deck.role`, `deck.orchestration.name` and `deck.orchestration.id`, so it is still counted with the pane's work. It ends when the agent ends its own session, which Claude Code reports, and otherwise when the pane's run ends; its `deck.run.end_reason` is then `unknown` unless the pane was closed or the daemon shut down. A run nests inside a nested run the same way. The deck recognises an agent started by its name (`claude`, `codex`, `opencode`, `pi`, `devin`, `agy`) on the terminal's `PATH`, inside an agent it can tell is that agent itself: a native install, Codex installed with npm, or a Nix package. An agent started by its full path, inside a sandbox that drops the deck's environment, or inside an agent you start through a wrapper script of your own, is counted in the pane's run. At most 16 nested runs are open in one pane at a time. A further Claude Code or Codex is counted in the pane's run; a further Pi or OpenCode is counted nowhere, and when the pane's agent is the same agent, the pane's run reports its tokens as `unavailable` with `incomplete`.

### Events on `agent.run`

| Event | Attributes | When |
| --- | --- | --- |
| `deck.status_change` | `deck.status.from`, `deck.status.to` | The status changed; the first has only `deck.status.to`. |
| `deck.intervention` | `deck.intervention.kind` | You typed into the pane from either client. |
| `deck.skill` | `deck.skill.name`, when a skill directory defines the skill | The agent loaded a skill with Claude Code's `Skill` tool or OpenCode's `skill` tool ([Skill names](#skill-names)). |
| `deck.ci.change` | `deck.ci.from`, `deck.ci.to`, `deck.pr.number` | The pull request's overall checks changed: `pending`, `passing` or `failing`. Sent once per pull request. |
| `deck.model_usage` | see [What a run used and how it ended](#what-a-run-used-and-how-it-ended) | One per model the run used. |

Every event also carries the run's `deck.agent`, `deck.role` and `deck.orchestration.id`. A run keeps its first 1024 events.

**Intervention kinds.** Keystrokes less than about five seconds apart count as one intervention, of the strongest kind in it:

| `deck.intervention.kind` | What you did |
| --- | --- |
| `interrupt` | Ctrl+C or Escape, including Escape at a permission prompt. |
| `answer` | Input while the card shows **Needs Input**. |
| `paste` | A paste the agent asked the terminal to mark (bracketed paste); otherwise a paste is `text`. |
| `text` | Typing, Enter or Backspace into a pane. |
| `navigate` | Only arrow keys, mouse clicks or scrolling sent to the agent, and other Alt or Ctrl shortcuts. |

Only the kind is sent. Input the deck sends itself (a task, a message, a scheduled prompt) is not counted.

### Skill names

`deck.skill.name` (such as `pr-create`) is sent only when a skill directory defines `<name>/SKILL.md`: a project's `.claude/skills`, `.agents/skills`, `.opencode/skills` or `.opencode/skill`, or your own `~/.claude/skills`, `~/.agents/skills` or `~/.config/opencode/skills`, and only for names of lowercase letters, digits, `-`, `_` and `.`, up to 64 characters. Built-in and plugin skills have no name. Codex, Pi and Devin runs have no `deck.skill` events.

## What a run used and how it ended

Each `agent.run` span carries the run's tokens per model, plan allowance, cost estimate and how it ended, read from each agent's own usage record with no setup.

**Every value says where it came from** in a `.provenance` attribute beside it:

| Provenance | Meaning |
| --- | --- |
| `provider_reported` | The agent's own count, as its provider reported it. |
| `estimated` | Worked out from other values. A cost is always this: list price for the tokens, **not what you were charged**. |
| `measured` | Seen by the deck itself, such as an exit status. |
| `unavailable` | Not known: the value is left out, and `.unavailable_reason` says why. |

**An unknown value is not sent as `0`.** Reasons:

| Reason | Meaning |
| --- | --- |
| `no_channel` | The deck has no way to learn this value for this agent ([Where each agent's figures come from](#where-each-agents-figures-come-from)). |
| `subscription_zero` | The agent reported cost 0 for work that used tokens, as a subscription provider does. |
| `unknown_price` | The agent did not know a model's price. |
| `not_recorded` | The agent kept no record for this run, for example because it was killed, or the deck's Pi extension or OpenCode plugin was not loaded. |
| `incomplete` | Part of the value was known and part was not. |
| `unrecognized_format` | The agent's record is in a format the deck does not know, as after an agent upgrade. |
| `window_reset`, `plan_changed`, `quota_decreased` | Codex's allowance window reset, its plan changed, or its used share went down during the run. |

On the `agent.run` span:

| Attribute | Value |
| --- | --- |
| `gen_ai.usage.input_tokens` | Input tokens across all models, cache reads and writes included. |
| `gen_ai.usage.output_tokens` | Output tokens across all models. |
| `gen_ai.usage.cache_read.input_tokens`, `gen_ai.usage.cache_write.input_tokens` | The input read from and written to the cache. |
| `deck.tokens.provenance`, `deck.tokens.unavailable_reason` | Where the token counts came from, or why they are unavailable. |
| `deck.cost.microusd` | Cost estimate in millionths of a US dollar: `12300` is $0.0123. |
| `deck.cost.provenance`, `deck.cost.unavailable_reason` | `estimated`, or why the cost is unavailable. |
| `deck.quota.plan` | Codex's plan (`plus`, `pro`, `team` and others), or `other`. |
| `deck.quota.window_minutes`, `deck.quota.resets_at` | Codex's allowance window length, and when it resets, in seconds since 1970. |
| `deck.quota.used_from_bp`, `deck.quota.used_to_bp` | The window's used share at the run's first and last figures, in hundredths of a percent: `1200` is 12%. |
| `deck.quota.provenance`, `deck.quota.unavailable_reason` | Where the allowance figures came from, or why they are unavailable. |
| `deck.run.termination` | How the run ended: `completed`, `failed`, `interrupted` or `unknown`. |
| `deck.run.termination.provenance` | `provider_reported` when the agent's record of its last turn decided it, `measured` when the deck did. |
| `deck.run.last_turn`, `deck.run.last_turn.provenance` | How the agent's last turn ended by its own record: `completed`, `failed`, `interrupted`, `mid_turn` or `unknown`. |
| `error.type` | For a failed run, the kind of failure from a known list (such as `rate_limit` or `server_overloaded`), or `other`; for a command, `nonzero_exit`. Never the message. |
| `http.response.status_code` | The HTTP status of the provider answer that failed the run, when recorded. |

One `deck.model_usage` event per model:

| Attribute | Value |
| --- | --- |
| `gen_ai.response.model` | The model, such as `claude-haiku-4-5-20251001`. Left out for a name the deck does not recognise as a known model's; its tokens are still sent. |
| `gen_ai.usage.input_tokens`, `gen_ai.usage.output_tokens`, `gen_ai.usage.cache_read.input_tokens`, `gen_ai.usage.cache_write.input_tokens` | That model's tokens. |
| `deck.tokens.provenance`, `deck.tokens.unavailable_reason`, `deck.cost.microusd`, `deck.cost.provenance`, `deck.cost.unavailable_reason` | That model's provenance and cost. |

A run with no known usage has one event without a model. When models differ in provenance, the run's total is `unavailable` with `incomplete`, and each event still carries what is known.

### Where each agent's figures come from

| Agent | Tokens | Cost | Allowance | How it ended |
| --- | --- | --- | --- | --- |
| Claude Code | Its session total, written when it exits. **End a run with `/exit`**: one killed or closed while running can be `not_recorded`. | Claude Code's estimate. | `no_channel` | Its last turn, with an API error's kind and HTTP status. |
| Codex | Its running total. | `no_channel` | Its plan and main window. **The share is the plan's, not the run's**: overlapping runs on one plan share a window. | Its last turn, with its error kind. |
| OpenCode | Each reply's tokens, through the deck's plugin. | OpenCode's figure; subscription providers give `subscription_zero`. | `no_channel` | Its last reply. |
| Pi | Each reply's tokens, through the deck's extension. | Pi's estimate. | `no_channel` | Its last reply. |
| Devin | `no_channel` | `no_channel` | `no_channel` | `unknown`, `measured` |
| Antigravity | `no_channel` | `no_channel` | `no_channel` | `unknown`, `measured` |
| A command the deck does not recognise as an agent | `no_channel` | `no_channel` | `no_channel` | Its exit status, `measured`: `completed` for 0, `failed` with `error.type` `nonzero_exit` otherwise, `interrupted` when you closed its pane or the daemon stopped, `unknown` for a signal. |

**Devin usage is unavailable: its reported token counts have not been verified against a signed-in session; missing values are not zero.** The deck reads none of Antigravity's usage.

An agent's own last turn decides `completed`, `failed` or `interrupted`; a record that stops mid-turn gives `interrupted` for a run you closed or the daemon stopped, and `unknown` otherwise, so a crash mid-turn is `unknown`. OpenCode and Pi figures arrive only while telemetry is on. An agent started inside another agent's terminal has [a run of its own](#agents-started-inside-another-agent).

## `agent.status`

One span per stretch of time in one status. Attributes: `deck.status`, plus `deck.run.id`, `deck.pane.id`, `deck.agent`, and `deck.role` and `deck.orchestration.id` for a role. Statuses, as on the dashboard ([Session Management](session-management.md)): `thinking`, `working`, `compacting`, `waiting` (**Needs Input**), `awaiting_command` (**Waiting**: the turn ended while a command it started still runs), `idle`, `error`, `blocked` and `unknown`.

## `agent.operation`

One span per shell command the agent ran, as the agent reports its shell tool calls (Claude Code's `Bash`, OpenCode's and Pi's `bash`, Devin's `exec`, Codex's shell tool; Antigravity reports none). Other tools produce no span.

| Attribute | Value |
| --- | --- |
| `deck.operation.program` | The program, without its directory: `cargo`, `npm`, `gh`. |
| `deck.operation.word` | The first argument, only when no option comes before it: `test` in `cargo test --workspace`, nothing in `git -C repo status`. |
| `deck.operation.commands` | Every command in the line, each as program or program and word, joined with `,`: `cargo fmt,cargo xtask` for `cargo fmt && cargo xtask affected-checks --run`. At most 8. See [Chained commands](#chained-commands). |
| `deck.operation.wrapped.program`, `deck.operation.wrapped.word` | The command a [wrapper](#wrapped-commands) runs: `cargo` and `test` for `timeout 600 cargo test`. |
| `deck.operation.declined`, `deck.operation.declined.syntax` | Only when there is no program: why ([Why a command has no program](#why-a-command-has-no-program)). |
| `deck.operation.end` | Only when the deck ended the span itself, so its duration is not the command's: `interrupted` (you pressed Escape or Ctrl+C while it ran), `turn_end` (the agent ended its turn with it open), `run_end` (open when the run ended), `cap` (the oldest of 64 open commands). |
| `deck.run.id`, `deck.pane.id`, `deck.agent`, `deck.role`, `deck.orchestration.id` | The run, as on `agent.status`. |

The span does not say whether the command succeeded; the agent's own telemetry does. Codex spans carry the program only. When you sum command time, exclude spans with `deck.operation.end` (`WHERE deck.operation.end does-not-exist` in Honeycomb).

### Which command, program and word are sent

The program and word describe the first command that does more than set up the next (`cd repo && cargo test` is `cargo test`), looking past `NAME=value` settings and `env`, `sudo`, `command`, `time` or `nice`. Nothing after the first argument is read; `bash -c 'cargo test'` is `cargo test`.

- **Plain commands only.** Up to the first argument, the command must be plain words of letters, digits and `/ . _ + : , @ % -`. Quotes, `$`, `$(…)`, backticks, comments, brackets, redirections, `~` or wildcards there, unknown prefix options, and shell grammar (`if`, `for`, `case`, `local`, `typeset`, `noglob`, `eval`, `exec` and the like) leave the command without a program.
- **Shape.** Program and word are each sent only when they are lowercase letters, digits, `.`, `_` and `-`, start with a letter or digit, and are at most 32 characters. Paths, URLs, uppercase, `=` and spaces are left out.
- **No word for these programs:** `echo`, `printf`, `cat`, `grep`, `rg`, `sed`, `awk`, `curl`, `wget`, `redis-cli`, `base64`, `head`, `tail`, `xargs`, `ssh`, `scp`, `sftp` and `rsync`.
- **No word after an option**, since an option can take the next argument as its value: `sshpass -p <password> ssh host` and `mysql -u admin db` send the program only.

The same rules apply to every command in `deck.operation.commands` and to the wrapped command. If your agents' first arguments can be private, drop all three of `deck.operation.word`, `deck.operation.commands` and `deck.operation.wrapped.word` in a Collector ([Trim what is sent](telemetry.md#trim-what-is-sent)).

### Chained commands

For a line joined with `&&`, `||`, `;` or `|`, `deck.operation.commands` lists the commands that shared the span's time, leaving out setup commands such as `cd`. The list stops at a command that would have no program, and after a command followed by anything other than plain words, one simple quoted string, or a redirection to another output or `/dev/null`. So `git commit -m 'Fix it' && git push` sends `git commit,git push`, and `cargo fmt > out.txt && cargo test` sends `cargo fmt`.

### Wrapped commands

`deck.operation.wrapped.*` is sent only for these wrappers: `timeout` (`timeout 600 cargo test`), `nohup`, `docker exec` (after its options and container; not with a `NAME=value` option), `kubectl exec` (after `--`), `nix develop` and `nix shell` (after `-c` or `--command`), and `devbox run` (after `--`). Any other wrapper, such as `uv run pytest`, is described as the wrapper alone, and so is one with unknown options, `--help`, or shell syntax before the command.

### Why a command has no program

`deck.operation.declined` says why, from a fixed list; for example `WHERE name = agent.operation AND deck.operation.program does-not-exist`, `GROUP BY deck.agent, deck.operation.declined`.

| `deck.operation.declined` | The first command that runs something… |
| --- | --- |
| `no_command` | is missing: no command, or a blank first line. |
| `setup_only` | does not exist: every command only sets up the next, such as `cd repo`. |
| `setup_syntax` | follows a setup command with shell syntax: `cd "$DIR" && cargo test`. |
| `assignment_syntax` | has a `NAME=value` with shell syntax: `STAMP=$(date) make`. |
| `prefix_option` | has a prefix (`env`, `sudo`, `command`, `time`, `nice`) with an unknown option. |
| `program_syntax` | names its program with shell syntax: `"$TOOL" run`. |
| `shell_grammar` | is shell grammar: `if`, `for`, `local`, `eval` and the like. |
| `shell_option` | runs a shell such as `bash` with an unknown option. |
| `shell_script_syntax` | runs a `-c` script that is not one plain word or simple quoted string: `bash -c "make $TARGET"`. |
| `program_shape` | names a program that is not a command word: `./Build.sh`. |
| `argument_syntax` | has shell syntax up to its first non-option argument: `grep "x" file`. |
| `codex_spacing` | (Codex) has an empty argument, or one starting or ending with a space. |
| `codex_shell` | (Codex) runs a shell other than as `<shell> -c <script>`. |
| `codex_syntax` | (Codex) names its program with shell syntax: `/bin/sh -lc 'cargo test'`. |
| `codex_setup` | (Codex) only sets up the next, such as `cd`. |
| `codex_prefix` | (Codex) is a prefix such as `sudo`, or a shell. |
| `other` | none of the above, such as `bash -c` with no script. |

For the `…_syntax` values, `deck.operation.declined.syntax` names the first character that is not plain: `quote`, `variable`, `substitution`, `heredoc`, `redirection`, `escape`, `group`, `glob`, `tilde`, `comment`, `equals` or `other`.

## `agent.ci`

One span per stretch of time a pull request had CI checks running, from when the deck first saw them `pending` to `passing` or `failing`, from the same check that puts the CI badge on the card. **Each stretch is sent once**, however many runs on one deck watch the pull request, as a child of the run that had watched it longest.

| Attribute | Value |
| --- | --- |
| `deck.pr.number` | The pull request. |
| `deck.ci.result` | `passing` or `failing`. Absent when every watching run ended first or moved to another pull request. |
| `deck.ci.checks.passing`, `deck.ci.checks.failing`, `deck.ci.checks.skipped` | Checks in each state at the end. |
| `deck.run.id`, `deck.pane.id`, `deck.agent`, `deck.role`, `deck.orchestration.id` | The parent run. |

The deck checks about once a minute (`DOT_AGENT_DECK_PR_REFRESH_SECS` in the daemon's environment), so start and end can each be one check late.

## `agent.handoff`

One span per task an orchestrator delegates, from when the task reaches the worker's inbox to when the worker's report reaches the orchestrator's, as a child of the orchestrator's `agent.run`.

| Attribute | Value |
| --- | --- |
| `deck.handoff.id` | The task's message id, which the worker passes to `work-done --task-id`. |
| `deck.run.id`, `deck.pane.id` | The orchestrator's run and pane. |
| `deck.role` | The role the task went to. |
| `deck.orchestration.id` | The orchestration. |
| `deck.handoff.worker.run.id` | The worker run that did the task; join on it to see what the worker did. |
| `deck.handoff.outcome` | `reported`; `undeliverable` (never reached its worker); `superseded` (a newer task to the same role replaced it); `worker_failed` (the worker [stopped on an error](idle-workers-and-notifications.md#the-reports)); `worker_blocked` (by a provider usage limit); `daemon_shutdown`; or `unknown` (no report before the orchestrator's run ended, or within a day). |
| `deck.handoff.undeliverable.reason` | `agent_exited`, `max_deliver`, `cancelled` or `inbox_shut`. |

Events: `deck.handoff.taken` when the worker took the task, and `deck.handoff.reported` at the end. So start to `taken` is waiting time, and `taken` to end is the worker's work. A report sent without `--task-id` matches no task: it is counted in `deck.handoffs.uncorrelated.count`, and the hand-off ends `unknown`.

## `agent.handoff.read`

One span per report the orchestrator read, from its arrival to the orchestrator's `dot-agent-deck ack`, so its duration is how long the report waited. A child of the report's `agent.handoff`, with the same `deck.handoff.id`, `deck.run.id`, `deck.pane.id`, `deck.role` and `deck.orchestration.id`.

Fetching without acknowledging is not a read. The deck forgets a report when the orchestrator's run ends, after a day, or past 256 waiting, so a `reported` hand-off with no read is usually a report nobody read.

## `daemon.health`

One span per interval, about once a minute, belonging to no run.

| Attribute | Value |
| --- | --- |
| `deck.daemon.memory.rss` | The daemon's memory in use, in bytes. Linux only. |
| `deck.daemon.runs.open` | Agent runs open at the end of the interval. |
| `deck.daemon.hook_latency.count` | Status reports from agents' hooks received in the interval. |
| `deck.daemon.hook_latency.p50_ms`, `deck.daemon.hook_latency.p95_ms`, `deck.daemon.hook_latency.max_ms` | How long those reports took to arrive, in milliseconds (a best estimate). Absent when the count is `0`. |
| `deck.daemon.attach_latency.count` | Times a client attached to an agent's terminal in the interval, reconnects included. |
| `deck.daemon.attach_latency.p50_ms`, `deck.daemon.attach_latency.p95_ms`, `deck.daemon.attach_latency.max_ms` | How long the daemon took to attach and send the pane's screen, in milliseconds. Absent when the count is `0`. |
| `deck.telemetry.spans.dropped` | Spans not sent since the daemon started because too many were waiting. A rise means spans were lost. |

To change the interval, set `DOT_AGENT_DECK_TELEMETRY_HEALTH_INTERVAL_MS` in the daemon's environment (at least 100). To stop these spans, drop them in a Collector ([Trim what is sent](telemetry.md#trim-what-is-sent)).

## The daemon's warnings and errors

The daemon sends each warning and error it logs as an OTLP log record to `<OTEL_EXPORTER_OTLP_ENDPOINT>/v1/logs`, every two seconds or so, with the spans' resource attributes.

**To stop these log records alone while traces keep flowing, set `OTEL_LOGS_EXPORTER=none` in the daemon's environment.** `OTEL_EXPORTER_OTLP_LOGS_ENDPOINT`, `OTEL_EXPORTER_OTLP_LOGS_PROTOCOL`, `OTEL_EXPORTER_OTLP_LOGS_HEADERS` and `OTEL_EXPORTER_OTLP_LOGS_TIMEOUT` override the general ones for them; `grpc` is not supported.

A record says **where** the daemon logged and how bad it was, not **what** it logged:

| Field or attribute | Value |
| --- | --- |
| `severityText`, `severityNumber` | `WARN` (13) or `ERROR` (17), whatever `RUST_LOG` says. |
| `deck.log.target` | The part of the deck that logged it, such as `dot_agent_deck::daemon_protocol`. |
| `code.file.path`, `code.line.number` | The source file and line of the log statement. |
| `deck.log.fields` | The names of the logged fields, such as `message,pane_id`, without values. |
| `deck.telemetry.logs.dropped` | On one record of a batch: warnings dropped because they arrived too fast. |

There is no message text: to read a warning, look up the same time in the daemon's own log ([Enabling Debug Logs](troubleshooting.md#enabling-debug-logs)), which alone has warnings about telemetry itself. A batch the backend refuses is lost.
