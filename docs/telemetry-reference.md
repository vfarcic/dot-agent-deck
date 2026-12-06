# Telemetry Reference

Every span, attribute, event and log record DOT Deck (`dot-agent-deck`) sends to your OpenTelemetry backend once [telemetry](telemetry.md) is on, with what each value means and the values it can take. Use it to write queries: filter and group by the attribute names below.

## Spans and runs

DOT Deck sends traces with seven kinds of spans:

| Span | One per | Parent |
| --- | --- | --- |
| [`agent.run`](#agentrun) | agent run | none (a trace of its own) |
| [`agent.status`](#agentstatus) | stretch of time the agent spent in one status | its run |
| [`agent.operation`](#agentoperation) | shell command the agent ran | its run |
| [`agent.ci`](#agentci) | stretch of time the run's pull request had CI checks running | its run |
| [`agent.handoff`](#agenthandoff) | task an orchestrator delegated | the orchestrator's run |
| [`agent.handoff.read`](#agenthandoffread) | report the orchestrator read | its `agent.handoff` |
| [`daemon.health`](#daemonhealth) | interval, about once a minute | none |

The daemon also sends its [warnings and errors as log records](#the-daemons-warnings-and-errors).

A run starts when the deck starts an agent in a pane and ends when the agent exits, its pane is closed, or the daemon shuts down. Restarting an agent in the same pane starts a new run with a new id. **A value the deck cannot determine is left out, not guessed and not sent empty.** The deck sends no span for a run that is still open when the daemon crashes or is killed by force.

**An `agent.run` span's `duration_ms` is how long the agent's pane lived, not how long the agent worked.** An agent that waits for you, or sits idle after its last turn, keeps its run open, so a run can last hours while the agent worked for minutes. For the time an agent worked, for example to compare what pull requests cost, add up the `duration_ms` of the run's [`agent.status`](#agentstatus) spans whose `deck.status` is `thinking`, `working` or `compacting`.

## Resource attributes (on everything the deck sends)

| Attribute | Value |
| --- | --- |
| `service.name` | `dot-agent-deck`, or `OTEL_SERVICE_NAME` |
| `service.version` | The deck's version |
| `host.name` | The machine's hostname. Tells several machines apart in one backend. |
| `deck.telemetry.schema_version` | `5`. It changes when the meaning of an attribute on this page changes, so you can keep data recorded before and after apart; a new attribute does not change it. Compare data within one version (the next table says what each version changed). |
| your own | Every pair from `OTEL_RESOURCE_ATTRIBUTES`. Your pairs cannot replace the four above; set `OTEL_SERVICE_NAME` to rename the service. |

What changed in each schema version:

| Version | Changed |
| --- | --- |
| `3` | Every `agent.status`, `agent.operation` and `agent.ci` span and every event on a run carries the run's agent, and its role for an orchestration role, as the deck knew them when it sent it. `agent.ci` spans and `deck.ci.change` events are sent once per pull request instead of once per run watching it, so compare CI counts within one version. `deck.agent` can come from the agent's hooks. `deck.pr.number` keeps the last pull request the run saw. `deck.intervention.kind` says what you did instead of always `input`, and `deck.interventions.count` includes voice answers the deck passes to the agent without typing them. |
| `4` | `deck.instructions.commit` changes only when `CLAUDE.md`, `AGENTS.md` or Markdown under `.claude/skills` changes (under `3`, any file under `.claude/skills`), so compare instruction versions within one schema version. |
| `5` | A shell command the agent never reported the end of ends when the agent's turn ends (`deck.operation.end` `turn_end` or `interrupted`) instead of at the run's end, so `run_end` counts and summed command time from `4` or older are not comparable with `5`. |

## `agent.run`

| Attribute | Value |
| --- | --- |
| `deck.run.id` | A new unique id for this run. The agent gets the same id, which is how its own telemetry joins the run ([Agents' own telemetry](telemetry.md#agents-own-telemetry)). |
| `deck.pane.id` | The pane the agent ran in. |
| `deck.agent` | `claude`, `opencode`, `codex`, `pi`, `devin`, `agy` (Antigravity), or `none` for a command the deck does not recognise as an agent. When the deck does not recognise the command that started the run (a launcher script, or a plain shell you start an agent from), the run takes the agent its hooks report once they report one. An agent the deck recognised at the start stays that agent, whatever its hooks say. |
| `deck.agent.source` | `spawn` when the deck knew the agent as it started the run, `hook` when it learned it from the agent's hooks. Absent when the run stayed `none`. |
| `deck.role` | The orchestration role, for an agent in an orchestration. |
| `deck.orchestration.name` | The orchestration's name. |
| `deck.orchestration.id` | The id of that run of the orchestration, the same for every role in it. |
| `deck.orchestrator` | `true` for the orchestration's orchestrator, `false` for its other roles. |
| `deck.instructions.commit` | The commit that last changed `CLAUDE.md`, `AGENTS.md` or a Markdown file under `.claude/skills` at the root of the agent's repository, wherever in it the agent runs, so you can compare runs before and after an instructions change. A change to only a script or other non-Markdown file beside a skill does not change it. Absent outside a git repository or when none of those has history. |
| `vcs.repository.name` | The last part of the repository's `origin` remote (`dot-agent-deck` for `git@github.com:vfarcic/dot-agent-deck.git`). The remote's URL is not sent. |
| `vcs.ref.head.name` | The git branch checked out in the agent's working directory when the run started, such as `agent/dispatch-fix-login` for a unit started by `dot-agent-deck dispatch`. Use it to join a run to its pull request even when the run ended before the pull request existed. It is the branch name as written, so it can carry private text ([What is never sent](telemetry.md#what-is-never-sent), [Trim what is sent](telemetry.md#trim-what-is-sent)). Absent outside a git repository, on a detached `HEAD`, or when the repository was too slow to answer (so a slow disk never delays an agent's start). A branch the agent switches to later is not recorded. |
| `deck.pr.number` | The pull request the agent's branch has, once the deck found it (the one the card's badge shows). The run keeps the last one it saw, even after the pull request merged and the branch has none. Absent when the run never saw one. |
| `deck.pr.numbers` | Every pull request the run saw, each once, in the order first seen, with a `,` before and after each number: `,2054,2056,`. To find the runs that worked on one pull request, filter on `deck.pr.numbers contains ,2054,`, commas included, so #20541 does not match. At most 32; later ones are left out, while `deck.pr.number` still names the last. Absent when the run never saw one. |
| `deck.dispatch.name` | For a run started by `dot-agent-deck dispatch`, the unit's name exactly as given; every role of a dispatched orchestration carries it. When the agent of a single-agent unit restarts, its new run can take a few seconds to get it, so a very short restarted run may lack it. |
| `deck.work.id` | The piece of work the run was part of. Every run for the same piece of work carries the same id: an agent restarted in its pane, every role of an orchestration, every agent of a dispatched single-agent unit, the agent a scheduled fire started. A pane you start yourself is a piece of work of its own. `GROUP BY deck.work.id` to see every run one piece of work took and what they spent together. The agent gets it in `DOT_AGENT_DECK_WORK_ID`. Absent only if the system's random number source fails. |
| `deck.run.end_reason` | Why the run ended: `exited` (the agent exited by itself), `closed` (its pane was closed, or the deck stopped the agent, for example to restart it in its pane), `daemon_shutdown` (the daemon shut down), or `unknown` when the deck could not tell. |
| `deck.run.exit_code` | The exit status of an agent or command that exited by itself. Absent when a signal ended it, its pane was closed, the daemon stopped, or the status could not be read. |
| `deck.status_changes.count` | How many status changes the run had. |
| `deck.interventions.count` | How many times you stepped in (`deck.intervention` events below). |
| `deck.operations.count` | How many shell commands the agent ran ([`agent.operation`](#agentoperation)). |
| `deck.skills.count` | How many times the agent loaded a skill (`deck.skill` events below). `0` for an agent whose skills the deck cannot see. |
| `deck.ci.rounds.count` | How many times the pull request's checks went from running to a result while this run watched it ([`agent.ci`](#agentci)). Runs watching the same pull request each count the same rounds, so do not add them up across runs: count the pull request's `agent.ci` spans that have a `deck.ci.result`, grouped by `deck.pr.number`. |
| `deck.ci.failures.count` | How many of those ended failing, counted the same way. |
| `deck.handoffs.uncorrelated.count` | How many reports the run received from `work-done` without a task id, which belong to no [`agent.handoff`](#agenthandoff). |

The run also carries what it used and how it ended: [What a run used and how it ended](#what-a-run-used-and-how-it-ended).

### Events on `agent.run`

| Event | Attributes | When |
| --- | --- | --- |
| `deck.status_change` | `deck.status.from`, `deck.status.to` | The agent's status changed. The first status of a run has only `deck.status.to`. |
| `deck.intervention` | `deck.intervention.kind` | You stepped in: you typed into the agent's pane from either client, or answered its question by voice in the desktop app. Kinds are in the next table. |
| `deck.skill` | `deck.skill.name`, when a skill directory defines the skill | The agent loaded a skill with Claude Code's `Skill` tool or OpenCode's `skill` tool. See [Skill names](#skill-names). |
| `deck.ci.change` | `deck.ci.from`, `deck.ci.to`, `deck.pr.number` | The overall result of the pull request's checks changed: `pending`, `passing` or `failing`. The first one for a pull request has only `deck.ci.to`. Sent once per pull request, on the run that has watched it longest. |
| `deck.model_usage` | see [What a run used and how it ended](#what-a-run-used-and-how-it-ended) | One per model the run used. |

Every event also carries `deck.agent`, and `deck.role` and `deck.orchestration.id` for an orchestration role, with the run's values; for a run that learned its agent from its hooks, an event from before that says `none`. A run keeps its first 1024 events; the counts on the run keep counting after that.

**Intervention kinds.** Keystrokes less than about five seconds apart count as one intervention, whose kind is the strongest of what you did in it, in this order:

| `deck.intervention.kind` | What you did |
| --- | --- |
| `interrupt` | Ctrl+C or Escape. So pressing Escape at a permission prompt is an `interrupt`. |
| `answer` | Input while the agent's card shows **Needs Input**, or an answer by voice in the desktop app, including one the deck passes to the agent without typing into the pane. |
| `paste` | A paste, when the agent asked the terminal to mark pastes (bracketed paste); otherwise a paste counts as `text`. A Ctrl+C or Escape inside a marked paste is part of the paste. |
| `text` | Typing, Enter or Backspace. Voice dictation into a pane counts as `text`. |
| `navigate` | Only moving around: arrow keys, mouse clicks or scrolling sent to the agent (when it asked for the mouse), and other Alt or Ctrl shortcuts. Scrolling the client's own history of the pane is not counted. |

Only the kind is sent, never what you typed or pasted. Not counted: input the deck sends on its own (a delegated task, a message, a scheduled prompt) and replies your terminal sends without you (answers to the agent's questions about cursor position or colours). An answer you type counts as `answer` only while the card shows **Needs Input**, so it follows what each agent reports ([Session management](session-management.md#which-agents-report-which-status)); a question asked in the agent's reply text, and Claude Code's reminder that it waits for your next prompt, are answered with `text`.

### Skill names

`deck.skill.name` is the skill's name, such as `pr-create`, sent only when a skill directory on your machine defines `<name>/SKILL.md`:

- in a project's `.claude/skills`, `.agents/skills`, `.opencode/skills` or `.opencode/skill`, in the agent's working directory or a directory above it up to the top of its repository;
- or in your own `~/.claude/skills` (`$CLAUDE_CONFIG_DIR/skills` when you set it), `~/.agents/skills` or `~/.config/opencode/skills`.

The name is sent only when it is lowercase letters, digits, `-`, `_` and `.`, at most 64 characters. Otherwise the event has no name: a built-in or plugin skill, a skill nested deeper in its directory, or a name nothing defines. Claude Code's own telemetry names every project skill `custom_skill`, so this is where the name is. A skill's arguments are not sent. Codex and Pi load a skill by reading its `SKILL.md` with ordinary tools, and Devin reports no skill tool, so their runs have no `deck.skill` events.

**Not sent yet.** A run does not say which issue it worked on, or which skill or command started it.

## What a run used and how it ended

Each `agent.run` span says how many tokens the run used on which model, how much of a plan's allowance it took, what it would cost, and how the agent's own work ended. The figures are the agent's own, read from the record each agent keeps of its usage on your machine, so they need no extra setup. Neither client shows them; they are in your backend only.

**Every value says where it came from**, in a `.provenance` attribute beside it:

| Provenance | Meaning |
| --- | --- |
| `provider_reported` | The agent's own count, as its provider reported it. |
| `estimated` | Worked out from other values. A cost is always this: what the tokens would cost at the agent's list price. **It is not what you were charged**, and on a subscription it is not what the run cost you. |
| `measured` | Seen by the deck itself, such as an exit status. |
| `unavailable` | Not known. The value is left out, and `.unavailable_reason` says why. |

**A value that is not known is not sent as `0`**: a `0` you see is one the agent counted. Reasons a value is unavailable:

| Reason | Meaning |
| --- | --- |
| `no_channel` | The deck has no way to learn this value for this agent (see [Where each agent's figures come from](#where-each-agents-figures-come-from)). |
| `subscription_zero` | The agent reported a cost of 0 for work that used tokens, as a subscription provider does. The cost is not knowable. |
| `unknown_price` | The agent did not know the price of a model the run used. |
| `not_recorded` | The agent kept no record for this run, for example because it was killed before writing its totals, or the deck's Pi extension or OpenCode plugin was not loaded. |
| `incomplete` | Part of the value was known and part was not, for example one session's record could not be read, or the agent stopped while writing it. |
| `unrecognized_format` | The agent's record is in a format the deck does not know, as can happen after an agent upgrade. |
| `window_reset`, `plan_changed`, `quota_decreased` | Codex's allowance window reset, its plan changed, or its used share went down during the run, so the run's share cannot be worked out. |

On the `agent.run` span:

| Attribute | Value |
| --- | --- |
| `gen_ai.usage.input_tokens` | Input tokens across all models, including tokens read from and written to the provider's cache. |
| `gen_ai.usage.output_tokens` | Output tokens across all models. |
| `gen_ai.usage.cache_read.input_tokens`, `gen_ai.usage.cache_write.input_tokens` | The parts of the input read from and written to the cache. |
| `deck.tokens.provenance`, `deck.tokens.unavailable_reason` | Where the token counts came from, or why they are unavailable. |
| `deck.cost.microusd` | Cost estimate across all models, in millionths of a US dollar: `12300` is $0.0123. |
| `deck.cost.provenance`, `deck.cost.unavailable_reason` | `estimated`, or why the cost is unavailable. |
| `deck.quota.plan` | Codex's plan (`plus`, `pro`, `team` and the others Codex reports), or `other` for a plan the deck does not know. |
| `deck.quota.window_minutes`, `deck.quota.resets_at` | The length of Codex's allowance window, and when it resets, in seconds since 1970. |
| `deck.quota.used_from_bp`, `deck.quota.used_to_bp` | The share of the window's allowance used when the run's first and last figures arrived, in hundredths of a percent: `1200` is 12%. |
| `deck.quota.provenance`, `deck.quota.unavailable_reason` | Where the allowance figures came from, or why they are unavailable. |
| `deck.run.termination` | How the run ended: `completed`, `failed`, `interrupted` or `unknown`. |
| `deck.run.termination.provenance` | `provider_reported` when the agent's record of its last turn decided it, `measured` when the deck did. |
| `deck.run.last_turn`, `deck.run.last_turn.provenance` | How the agent's last turn ended, by its own record: `completed`, `failed`, `interrupted`, `mid_turn` or `unknown`; `unavailable` with `not_recorded` when the agent kept no record. An interactive agent completes a turn and then waits, so this is kept beside the termination. |
| `error.type` | For a failed run, the kind of failure, such as `rate_limit` or `server_overloaded`, from a list of kinds the agents are known to report, or `other`. For a command, `nonzero_exit`. Never the error's message. |
| `http.response.status_code` | The HTTP status of the provider's answer that failed the run, when the agent recorded one. |

One `deck.model_usage` event per model the run used:

| Attribute | Value |
| --- | --- |
| `gen_ai.response.model` | The model, such as `claude-haiku-4-5-20251001` or `gpt-5.4-mini`. Left out for a name the deck does not recognise as a known model's (a custom or local model, or a known name with your own prefix, path or suffix); its tokens are still sent. A private name that has the form of a public one, such as a known model followed by a date-shaped revision, is sent as written, so keep private content out of model names. |
| `gen_ai.usage.input_tokens`, `gen_ai.usage.output_tokens`, `gen_ai.usage.cache_read.input_tokens`, `gen_ai.usage.cache_write.input_tokens` | That model's tokens. |
| `deck.tokens.provenance`, `deck.tokens.unavailable_reason`, `deck.cost.microusd`, `deck.cost.provenance`, `deck.cost.unavailable_reason` | That model's provenance and cost estimate. |

A run with no usage known has one `deck.model_usage` event without a model, its tokens and cost unavailable with the reason. A run whose models differ in provenance, such as one with a cost estimate and one without, has its total `unavailable` as `incomplete`; the per-model events still carry what is known.

### Where each agent's figures come from

| Agent | Tokens | Cost | Allowance | How it ended |
| --- | --- | --- | --- | --- |
| Claude Code | Its own session total, written when it exits. **End a Claude Code run with `/exit`**: one that is killed, or whose pane is closed while it runs, can have its tokens `not_recorded`. A resumed session counts only what it added (`incomplete` when that cannot be told), and starting a new conversation (for example with `/clear`) and leaving before sending anything can make the tokens `incomplete`. | Claude Code's own estimate. | `no_channel` | Its last turn, with the kind of an API error and its HTTP status. |
| Codex | Its own running total. | `no_channel`: Codex reports no cost. | Its plan and main allowance window. **The used share is the plan's, not the run's alone**: runs on the same plan that overlap share one window, and the first figure arrives with the run's first reply, so the difference between the two figures is not an exact count of what the run took. | Its last turn, with its error kind. |
| OpenCode | Each reply's tokens, through the deck's OpenCode plugin. | OpenCode's own figure. Subscription providers report 0, sent as `unavailable` with `subscription_zero`. | `no_channel` | Its last reply. |
| Pi | Each reply's tokens, through the deck's Pi extension. | Pi's own estimate. | `no_channel` | Its last reply. |
| Devin | `no_channel` | `no_channel` | `no_channel` | `unknown`, `measured` |
| Antigravity | `no_channel` | `no_channel` | `no_channel` | `unknown`, `measured` |
| A command the deck does not recognise as an agent | `no_channel` | `no_channel` | `no_channel` | Its exit status, `measured`: `completed` for 0, `failed` with `error.type` `nonzero_exit` for any other, `interrupted` when you closed its pane or the daemon stopped, `unknown` when a signal ended it. |

**Devin usage is unavailable: its reported token counts have not been verified against a signed-in session; missing values are not zero.** Antigravity usage is unavailable too: the deck reads none of `agy`'s usage yet.

For an agent, its own last turn decides when it completed, failed or was interrupted (`provider_reported`). When its record stops mid-turn, a run you closed or the daemon stopped is `interrupted`, and any other is `unknown` (`measured`). So an agent that exits by itself after finishing is `completed`, and a crash mid-turn is `unknown`, not `failed`.

The OpenCode and Pi figures arrive only while telemetry is on, through the plugin and extension the deck installs. An OpenCode or Pi started before you updated the deck, or one that did not load them, has its usage `not_recorded`.

An agent started inside another agent's pane, as a program of that pane, has no run of its own: its usage is added to that pane's run when it is the same agent, and not recorded when it is another. An agent the deck starts in a new pane has its own run, whichever pane asked for it.

## `agent.status`

One span per stretch of time in one status, ending at the next change or with the run. Attributes: `deck.status`, plus `deck.run.id`, `deck.pane.id`, `deck.agent`, and `deck.role` and `deck.orchestration.id` for an orchestration role, so you can query status time without the parent (a span that ended before a run learned its agent from its hooks says `none`). The statuses are the ones the dashboard shows ([Session Management](session-management.md)): `thinking`, `working`, `compacting`, `waiting` (**Needs Input**), `awaiting_command` (**Waiting**: the turn ended while a command the agent started in it still runs), `idle`, `error`, `blocked` and `unknown`.

## `agent.operation`

One span per shell command the agent ran, from when the agent started it to when it finished, as the agent reports its shell tool calls. Other tools, such as reading or editing a file, produce no span.

| Attribute | Value |
| --- | --- |
| `deck.operation.program` | The program the command runs, without its directory: `cargo`, `npm`, `gh`. |
| `deck.operation.word` | The first argument after the program, only when no option comes before it: `test` in `cargo test --workspace`, `pr` in `gh pr checks`, nothing in `git -C repo status`. |
| `deck.operation.commands` | Every command in the line, in order, each as its program or program and word, joined with `,`: `cargo fmt,cargo xtask` for `cargo fmt && cargo xtask affected-checks --run`, `cargo test` for a single command. At most 8. Absent when the first command has no program. See [Chained commands](#chained-commands). |
| `deck.operation.wrapped.program`, `deck.operation.wrapped.word` | The program and word of the command a [wrapper](#wrapped-commands) runs: `cargo` and `test` for `timeout 600 cargo test`. |
| `deck.operation.declined`, `deck.operation.declined.syntax` | Present only when the span has no `deck.operation.program`: why, from the fixed lists in [Why a command has no program](#why-a-command-has-no-program). |
| `deck.operation.end` | Present only when the deck ended the span itself, so its duration is not the command's: `interrupted` (you pressed Escape or Ctrl+C in the pane while the command ran and the agent then ended its turn or run without reporting the end; the span ends at the first such key), `turn_end` (the agent ended its turn with the command still open), `run_end` (still open when the run ended), `cap` (the oldest of 64 open commands when the agent started another). |
| `deck.run.id`, `deck.pane.id`, `deck.agent`, `deck.role`, `deck.orchestration.id` | The run, as on `agent.status`. |

The span does not say whether the command succeeded. Claude Code's tool-result events and Pi's `pi.tool_result`, joined by `deck.run.id`, do ([Agents' own telemetry](telemetry.md#agents-own-telemetry)).

**Spans the deck ended itself.** Some agents do not report when some commands end: a command you interrupt with Escape in Claude Code, a failed command in Claude Code older than 2.1.78, a `bash` call that throws in OpenCode (such as one whose permission you rejected), and a shell call you interrupted in Codex. The deck ends such a span when the agent's turn ends, or at the first Escape or Ctrl+C you pressed while the command ran. A command a subagent started can outlive the main turn, so its span lasts until the run ends. When you sum command time, exclude these spans, for example with `WHERE deck.operation.end does-not-exist` in Honeycomb: `interrupted` spans are close to the command's duration, `turn_end` and `run_end` spans last longer.

Which agents report their shell commands:

| Agent | Shell commands become `agent.operation` spans |
| --- | --- |
| Claude Code | Yes, its `Bash` tool. |
| OpenCode | Yes, its `bash` tool. |
| Codex | Yes, its shell tool, through the hooks the deck installs for Codex. Codex does not report where each argument ends, so the deck sends the program only, never a word, and no program when the word naming it is not plain or the program is uncertain. Codex spans name one command at most and no wrapped command. |
| Devin | Yes, its `exec` tool. |
| Antigravity | No. |
| Pi | Yes, its `bash` tool, through the deck's Pi extension. |

### Which command, program and word are sent

`deck.operation.program` and `deck.operation.word` describe the first command on the first line that does more than set up the next one, so `cd repo && cargo test` is `cargo test`. The deck looks past `NAME=value` settings and a prefix such as `env`, `sudo`, `command`, `time` or `nice` in front of the program, so `sudo cargo test` is `cargo test`. Nothing after the first argument is read, so `cargo test 2>&1 | tail` is still `cargo test`, and `bash -c 'cargo test'` is described by the plain command inside the quotes.

**Program and word are sent only for plain commands.** Up to and including the first argument, the command must be plain words of letters, digits and `/ . _ + : , @ % -`, plus `NAME=value` settings with such a value. A command recorded without a program or word (only the span and its duration) is one that:

- uses other shell syntax before or in its first argument: quotes, a `$` variable or `$(…)`, backticks, a comment, brackets or braces, a redirection, `~` or a wildcard;
- has wrapper or prefix options the deck does not know;
- is shell grammar rather than a program: a reserved word of sh, bash or zsh (other than `time` and `export`, which the deck looks past) such as `if`, `for`, `case`, `foreach` or `repeat`; a declaration such as `local` or `typeset`; a modifier such as `noglob` or `builtin`; or `eval` or `exec`.

A shell that reads its script from standard input, such as `bash -s`, sends the shell's name with no word and ignores the script's arguments, so `bash -s '$X'` still sends `bash`; the shell's own options must still be plain.

**Shape.** The program and the word are each sent only when they look like a command word: lowercase letters, digits, `.`, `_` and `-`, starting with a letter or digit, at most 32 characters. A path, a URL, a quoted message, anything with an uppercase letter, `=` or a space, or anything longer is left out.

**Programs whose word is not sent.** The shape does not make a word safe (a short lowercase password, file or host name has it too), so for `echo`, `printf`, `cat`, `grep`, `rg`, `sed`, `awk`, `curl`, `wget`, `redis-cli`, `base64`, `head`, `tail`, `xargs`, `ssh`, `scp`, `sftp` and `rsync` only the program is sent. A command of these programs whose first argument uses shell syntax, such as `grep "x" file`, is still recorded without a program. For other programs the word is sent only when no option comes before it, since an option can take the next argument as its value: `sshpass -p <password> ssh host` and `mysql -u admin db` send the program and no word.

These rules apply to every command in `deck.operation.commands` and to the wrapped command. If your agents run programs whose first argument can be private, drop all three of `deck.operation.word`, `deck.operation.commands` and `deck.operation.wrapped.word` in a Collector ([Trim what is sent](telemetry.md#trim-what-is-sent)); `deck.operation.commands` holds the same word, so dropping `deck.operation.word` alone does not cover it.

### Chained commands

An agent often runs several commands in one line, joined with `&&`, `||`, `;` or `|`. The span lasts for the whole line and the agent does not report how long each command took, so `deck.operation.commands` lists the commands that shared that time. Each is described by the rules in [Which command, program and word are sent](#which-command-program-and-word-are-sent), and setup commands such as `cd` are left out. The list stops:

- at the first command that would be recorded without a program, or a setup command that uses shell syntax, such as `cd "$DIR"`;
- after a command with anything after its first argument other than plain words (a `=` is fine), text in one pair of quotes with no quote, `$`, backtick or `\` inside, and `2>&1`-style redirections to another output or `/dev/null`. A `$` variable, a comment, a `>` to a file or a lone `&` ends it.

So `cargo fmt && cargo test` sends `cargo fmt,cargo test`, `git commit -m 'Fix it' && git push` sends `git commit,git push`, and `cargo fmt > out.txt && cargo test` sends `cargo fmt`. The quoted message, like everything after a command's first argument, is not sent.

### Wrapped commands

For a first command that runs another command, `deck.operation.wrapped.program` and `deck.operation.wrapped.word` describe the command it runs, by the same rules, for these wrappers only:

| Wrapper | Where the command it runs starts |
| --- | --- |
| `timeout` | After its options and the duration: `timeout 600 cargo test`. |
| `nohup` | Straight after it: `nohup cargo build`. |
| `docker exec` | After its options and the container: `docker exec -it box make ci`. An option given as `NAME=value`, such as `-e FOO=1`, sends no wrapped command. |
| `kubectl exec` | After `--`: `kubectl exec -it pod -- make ci`. |
| `nix develop`, `nix shell` | After `-c` or `--command`: `nix develop -c cargo test`. |
| `devbox run` | After a `--` that has only options before it: `devbox run -- cargo test`. |

Any other wrapper, such as `uv run pytest` or `poetry run pytest`, is described as the wrapper alone. A wrapper with options the deck does not know, given `-h`, `--help` or `--version`, or with quotes or other shell syntax before the command it runs, sends no wrapped command. Prefixes such as `env`, `sudo` and `time` are looked past, not wrappers.

### Why a command has no program

A span recorded without a program says why in `deck.operation.declined`, so you can see which kinds of command go unnamed, for example `WHERE name = agent.operation AND deck.operation.program does-not-exist`, `GROUP BY deck.agent, deck.operation.declined, deck.operation.declined.syntax`. The values come from a fixed list; none is read out of the command.

| `deck.operation.declined` | The first command that runs something… |
| --- | --- |
| `no_command` | The agent reported no command, or its first line is blank. |
| `setup_only` | Every command on the line only sets up the next one, such as `cd repo`. |
| `setup_syntax` | A setup command such as `cd` uses shell syntax: `cd "$DIR" && cargo test`. |
| `assignment_syntax` | A `NAME=value` setting in front of the program uses shell syntax: `STAMP=$(date) make`. |
| `prefix_option` | A prefix (`env`, `sudo`, `command`, `time` or `nice`) has an option the deck does not know. |
| `program_syntax` | The word naming the program uses shell syntax: `"$TOOL" run`. |
| `shell_grammar` | It is shell grammar rather than a program: `if`, `for`, `local`, `eval` and the others in [Which command, program and word are sent](#which-command-program-and-word-are-sent). |
| `shell_option` | A shell such as `bash` has an option the deck does not know. |
| `shell_script_syntax` | A shell's `-c` script is not one plain word or one pair of quotes with no quote, `$`, backtick or `\` inside: `bash -c "make $TARGET"`. |
| `program_shape` | The program's name is not a command word ([Which command, program and word are sent](#which-command-program-and-word-are-sent)): `./Build.sh`. |
| `argument_syntax` | An argument, up to and including the first one that is not an option, uses shell syntax: `grep "x" file`, `cargo --config=x build`. |
| `codex_spacing` | Codex: an empty argument, or one that starts or ends with a space. |
| `codex_shell` | Codex: a shell run other than as `<shell> -c <script>`. |
| `codex_syntax` | Codex: the word naming the program uses shell syntax: `/bin/sh -lc 'cargo test'`. |
| `codex_setup` | Codex: the program only sets up the next one, such as `cd`. |
| `codex_prefix` | Codex: the program is a prefix such as `sudo`, or a shell. |
| `other` | None of the above, such as `bash -c` with no script. |

`deck.operation.declined.syntax` is present for the `…_syntax` values and names the first character a plain word cannot hold (for a `NAME=value` setting, in its value; for a quoted `-c` script, the first quote, `$`, backtick or `\` inside the quotes): `quote` (`'` or `"`), `variable` (`$NAME` or `${…}`), `substitution` (`$(…)` or a backtick), `heredoc` (`<<`), `redirection` (`<` or `>`), `escape` (`\`), `group` (`(`, `)`, `{` or `}`), `glob` (`*`, `?`, `[` or `]`), `tilde` (`~`), `comment` (`#`), `equals` (a `=` outside a `NAME=value` setting) or `other`.

## `agent.ci`

One span per stretch of time a pull request had CI checks running, from when the deck first saw them `pending` to when it saw them `passing` or `failing`. It comes from the same check that puts the CI badge on the agent's card, for the pull request of the agent's branch. **Each stretch is sent once**, however many of the deck's runs watch the pull request (two decks, such as on two machines, each send their own): it is a child of the run that had watched the pull request longest when the checks started, and can end after that run did.

| Attribute | Value |
| --- | --- |
| `deck.pr.number` | The pull request. |
| `deck.ci.result` | `passing` or `failing`. Absent when the stretch ended otherwise: every run watching ended first, or their branches moved to another pull request. |
| `deck.ci.checks.passing`, `deck.ci.checks.failing`, `deck.ci.checks.skipped` | How many checks were in each state when the stretch ended. |
| `deck.run.id`, `deck.pane.id`, `deck.agent`, `deck.role`, `deck.orchestration.id` | The run the span is a child of, as on `agent.status`. |

The deck checks the pull request about once a minute (`DOT_AGENT_DECK_PR_REFRESH_SECS` in the daemon's environment changes that), so a stretch's start and end are each up to one check late: compare CI times over many runs. GitHub's roll-up of checks does not say which CI system ran each one, so to compare two CI setups, compare the periods before and after you switched.

## `agent.handoff`

One span per task an orchestrator delegates to a role, from when the deck puts the task in the worker's inbox to when the worker's report reaches the orchestrator's inbox. It is a child of the orchestrator's `agent.run`. When the orchestrator then reads the report, an [`agent.handoff.read`](#agenthandoffread) span records that.

| Attribute | Value |
| --- | --- |
| `deck.handoff.id` | The task's message id, the id the worker passes to `work-done --task-id`. |
| `deck.run.id`, `deck.pane.id` | The orchestrator's run and pane. |
| `deck.role` | The role the task went to. |
| `deck.orchestration.id` | The orchestration, as on `agent.run`. |
| `deck.handoff.worker.run.id` | The `deck.run.id` of the worker's run that did the task (the one that sent the report, else the one the task was given to). Join on it to see what the worker did. |
| `deck.handoff.outcome` | `reported` (the report arrived); `undeliverable` (the task never reached its worker); `superseded` (a newer task to the same role replaced it before the worker acknowledged it); `worker_failed` (the orchestrator was told the worker [stopped on an error](idle-workers-and-notifications.md#the-reports)); `worker_blocked` (told the worker is blocked by a provider usage limit) — for those two, a report the worker sends later is not counted on the hand-off; `daemon_shutdown` (the daemon stopped first); `unknown` (the orchestrator's run ended with no report, or the hand-off was open after a day). |
| `deck.handoff.undeliverable.reason` | For `undeliverable`: `agent_exited` (the worker exited first), `max_deliver` (handed out too many times without being acknowledged), `cancelled` (you cancelled its delivery) or `inbox_shut` (the daemon was stopping). |

Events: `deck.handoff.taken` when the worker took the task from its inbox, and `deck.handoff.reported` when its report reached the orchestrator's inbox, at the span's end. So the span's start to `deck.handoff.taken` is how long the task waited for the worker, and `deck.handoff.taken` to the end is the worker's work. A superseded task keeps its hand-off open until its own report arrives, unless the newer task replaced it before the worker acknowledged it.

A report sent with `work-done` but without `--task-id` cannot be matched to a task: it is counted in `deck.handoffs.uncorrelated.count` on the run that received it, and the hand-off ends `unknown` with its orchestrator's run. Only the ids, the role and the outcome are sent, never the task, the report or a message's subject.

## `agent.handoff.read`

One span per report the orchestrator read, from when the report reached its inbox to when the orchestrator acknowledged it (`dot-agent-deck ack`), so its duration is how long the report waited to be read. It is a child of the report's `agent.handoff` and starts where that span ends.

| Attribute | Value |
| --- | --- |
| `deck.handoff.id` | The task's message id, as on its `agent.handoff`. |
| `deck.run.id`, `deck.pane.id` | The orchestrator's run and pane. |
| `deck.role` | The role the task went to. |
| `deck.orchestration.id` | The orchestration, as on `agent.run`. |

Fetching a report without acknowledging it is not a read. The deck forgets a report when the orchestrator's run ends, when it is a day old, or when more than 256 are waiting (oldest first), and acknowledging a forgotten report records nothing. So an `agent.handoff` with outcome `reported` and no `agent.handoff.read` with the same `deck.handoff.id` is usually a report nobody read, but possibly one read after the deck forgot it.

## `daemon.health`

One span per interval, about once a minute, from the daemon that runs your agents. It belongs to no run.

| Attribute | Value |
| --- | --- |
| `deck.daemon.memory.rss` | The daemon's memory in use, in bytes, at the end of the interval. Linux only. |
| `deck.daemon.runs.open` | How many agent runs the daemon had open at the end of the interval. |
| `deck.daemon.hook_latency.count` | How many status reports from agents' hooks reached the deck in the interval. Updates the deck makes itself, such as a pane closing, are not counted. |
| `deck.daemon.hook_latency.p50_ms`, `deck.daemon.hook_latency.p95_ms`, `deck.daemon.hook_latency.max_ms` | How long those reports took to reach the deck, in milliseconds (median, 95th percentile, slowest), measured from the hook's own timestamp, so a best estimate. Absent when the count is `0`. |
| `deck.daemon.attach_latency.count` | How many times a client (the TUI or the desktop app) attached to an agent's terminal in the interval, reconnects included. Failed attaches are not counted. |
| `deck.daemon.attach_latency.p50_ms`, `deck.daemon.attach_latency.p95_ms`, `deck.daemon.attach_latency.max_ms` | How long the daemon took to attach and send the pane's current screen, in milliseconds. A slow value means the agent's terminal came up late in the client. Absent when the count is `0`. |
| `deck.telemetry.spans.dropped` | How many spans the deck could not send since the daemon started, because too many were waiting. It only grows; a rise between two intervals means spans were lost in between. |

In a busy interval the percentiles are estimated from a sample; the count and the slowest are exact. To send it more or less often, set `DOT_AGENT_DECK_TELEMETRY_HEALTH_INTERVAL_MS` in the daemon's environment to the interval in milliseconds (at least 100; a value that is not a whole number above `0` keeps the one-minute default). To stop it, drop the `daemon.health` spans in a Collector ([Trim what is sent](telemetry.md#trim-what-is-sent)).

## The daemon's warnings and errors

Besides the traces, the daemon sends each warning and error it logs as an OTLP log record, so a problem the daemon logs shows up in your backend next to the runs it affected. Records go to `<OTEL_EXPORTER_OTLP_ENDPOINT>/v1/logs`, every two seconds or so, with the same resource attributes as the spans.

**To stop these log records alone while traces keep flowing, set `OTEL_LOGS_EXPORTER=none` in the daemon's environment.** The `OTEL_EXPORTER_OTLP_LOGS_ENDPOINT`, `OTEL_EXPORTER_OTLP_LOGS_PROTOCOL`, `OTEL_EXPORTER_OTLP_LOGS_HEADERS` and `OTEL_EXPORTER_OTLP_LOGS_TIMEOUT` variables override the general ones for these records; `grpc` is not supported for them.

A record says **where** the daemon logged and how bad it was, not **what** it logged:

| Field or attribute | Value |
| --- | --- |
| `severityText`, `severityNumber` | `WARN` (13) or `ERROR` (17). Nothing below a warning is sent, whatever `RUST_LOG` says. |
| `deck.log.target` | The part of the deck that logged it, such as `dot_agent_deck::daemon_protocol`. |
| `code.file.path`, `code.line.number` | The source file and line of the log statement, such as `src/daemon_protocol.rs`. A file from outside the deck's own source is left out. |
| `deck.log.fields` | The names of the fields the statement logs, comma-separated, such as `message,pane_id`. Their values are not sent. |
| `deck.telemetry.logs.dropped` | On one record of a batch: how many warnings were dropped because they arrived faster than they could be sent. |

There is no message text: the record has no body. To read what a warning said, look up the same time in the daemon's log on your machine ([Enabling Debug Logs](troubleshooting.md#enabling-debug-logs)); the file and line tell you which statement it was.

The records and the log file differ: warnings about the telemetry itself, such as an export the backend refused, are only in the log file (at most one a minute); warnings from libraries the deck uses are sent even though the log file records only their errors (one logged through Rust's `log` crate says `deck.log.target` `log` and has no file or line). Each batch is sent once: one your backend does not accept is lost, and so are the last two seconds of warnings when the daemon stops.
