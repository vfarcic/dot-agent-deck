# Orchestration configuration

This page is the reference for the orchestration part of `.dot-agent-deck.toml`, the file in your project directory that defines the teams of AI agents DOT Deck (`dot-agent-deck`) can start: every key, what `dot-agent-deck validate` reports, the suggested roles, two example teams, and several orchestrations in one file. The desktop app and the TUI read the same file. To write your first one, follow [Orchestration → Set up a three-role orchestration](orchestration.md#set-up-a-three-role-orchestration).

## Configuration reference

### Where the file is read from

The deck reads `.dot-agent-deck.toml` only from the directory the orchestration is opened in, not from parent directories. A dispatched unit reads the copy in its own worktree ([Dispatcher Mode](dispatcher-mode.md)).

When edits take effect:

- A worker's `prompt_template` and `clear`: on its next task. Its `command` or `agent`: when its agent next starts, which for a `clear = false` worker means [`dot-agent-deck pane restart <role>`](orchestration.md#restarting-and-spawning-worker-panes).
- The orchestrator's `prompt_template` and the workers' names and `description`s: when you start the orchestration again.
- A role you add: start it into the running orchestration with [`dot-agent-deck pane spawn <role>`](orchestration.md#restarting-and-spawning-worker-panes). A renamed role: after you start the orchestration again.

Unknown keys are ignored without a warning, even by `validate`, so a misspelled key (`promt_template`) silently has no effect.

### Top-level keys

These go **above the first table header**; below one, TOML attaches the key to that table and the deck ignores it.

| Key | Type | Default | Description |
|---|---|---|---|
| `worker_response_timeout_minutes` | integer | `120` | Minutes a worker may take before the orchestrator is told it has not reported. `0` turns the report off; `1`–`10080` are used as written; any other value falls back to `120`. See [Idle Workers & Notifications](idle-workers-and-notifications.md#change-how-long-a-worker-may-take). |
| `[features]` | table | — | Feature flags such as `experimental`. See [Configuration](configuration.md). |
| `[[orchestrations]]` | array of tables | none | One entry per orchestration; see [`[[orchestrations]]`](#orchestrations). |

### `[[orchestrations]]`

| Key | Type | Required | Default | Description |
|---|---|---|---|---|
| `name` | string | no | the directory's name | Shown in the tab bar and on the `Orch: <name>` Mode chip; used by `dispatch --orchestration <name>` and a schedule's `shape = "orchestration:<name>"`. |
| `default` | boolean | no | `false` | Marks the orchestration a run opens when nothing names one. See [Which orchestration a schedule opens](#which-orchestration-a-schedule-opens). |
| `extends` | string | no | — | The `name` of another orchestration in the same file whose roles this one inherits. See [Sharing a workflow with `extends`](#sharing-a-workflow-with-extends). |
| `on_demand` | boolean | no | `false` | Starts only the orchestrator when the orchestration opens; each task to a role starts a new instance of it. Inherited through `extends`. Will become the default in a later release; set `false` to keep every role starting at open. See [On-demand workers](orchestration-on-demand.md). |
| `subscribe` | array of strings | no | `[]` | Announcement topics received by roles in this orchestration. See [Announcements and pooled jobs](orchestration-delegation.md#announcements-and-pooled-jobs). |
| `roles` | array of tables | yes | — | The roles, written as `[[orchestrations.roles]]` entries. `validate` requires at least two after inheritance. A block that `extends` another may list only the roles it changes. |

### `[[orchestrations.roles]]`

| Key | Type | Required | Default | Description |
|---|---|---|---|---|
| `name` | string | yes | — | Shown on its card and passed to `delegate --to`, `pane restart` and `pane spawn`. Unique within the orchestration, case-sensitive, without `/`, `\` or `..`. |
| `command` | string | yes | — | The shell command that starts the role's agent in the orchestration's directory, such as `claude --model sonnet`, `codex`, `agy` or `devbox run agent-coder`. Optional only for a role inherited through `extends`. |
| `agent` | string | no | derived from `command` | Which agent `command` starts, when `command` runs it through a launcher: one of `claude`, `opencode`, `pi`, `codex`, `devin`, `agy`. See [Declaring the agent behind a launcher command](#declaring-the-agent-behind-a-launcher-command). |
| `start` | boolean | no | `false` | `true` marks the orchestrator. `validate` requires exactly one role with `start = true`. |
| `description` | string | no | — | What the role is for; the orchestrator reads it to choose a worker. |
| `prompt_template` | string | no | — | Standing instructions: at the top of every task a worker receives, or in the orchestrator's context when it starts. |
| `clear` | boolean | no | `true` | `true` starts a fresh agent for each task; `false` keeps the agent and its conversation ([What `clear` does to delivery](orchestration-delegation.md#what-clear-does-to-delivery)). |
| `subscribe` | array of strings | no | `[]` | Additional announcement topics received by this role. |
| `take_offers` | array of strings | no | `[]` | Job pools this role can take work from. |
| `runs_in` | string | no | `"local"` | Where the role's agent runs: `"local"` on the deck's machine, or `"substrate"` in Agent Substrate. Any role can run in Substrate, the orchestrator included. See [Running a role in Substrate](#running-a-role-in-substrate). |
| `network` | array of strings | no | `[]` | Sites the role's agent may reach in Substrate beside the deck's list, such as `["docs.rs", "*.crates.io"]`. See [What an agent can reach](substrate-credentials.md#what-an-agent-can-reach). |
| `env_passthrough` | array of strings | no | `[]` | Names of environment variables the role's agent is given in Substrate, such as `["RUST_LOG"]`; it gets none of yours otherwise. See [Give a role an environment variable](substrate-credentials.md#give-a-role-an-environment-variable). |

### Running a role in Substrate

`runs_in = "substrate"` starts that role's agent in [Agent Substrate](substrate.md) instead of on the deck's machine, so one team can mix local and Substrate roles:

```toml
[[orchestrations.roles]]
name = "coder"
command = "claude"
runs_in = "substrate"
```

- Leaving `runs_in` out, or writing `runs_in = "local"`, runs the role on the deck's machine. Any other value stops the file from loading, with an error that names the role and the two accepted values.
- The role runs in Substrate however it starts: when you open the orchestration, when it is dispatched, and with `pane spawn` and `pane restart`. A `clear = true` worker's fresh agent for each task, and `pane restart`, start the new agent in the same Substrate sandbox, so the files it keeps there stay.
- If the deck's Substrate settings are not complete, the role does not start, and you see why (for example `the role runs in Substrate (runs_in = "substrate"), but Substrate is not set up on this deck: set … in the Substrate settings`). It does not start on the deck's machine instead ([Run an orchestration role in Substrate](substrate.md#run-an-orchestration-role-in-substrate) has the other cases). Set up Substrate as [Run Agents in Agent Substrate](substrate.md) describes. On a daemon too old to run roles in Substrate, the TUI refuses the role with "this deck's daemon is too old to run roles in Substrate; upgrade it" ([When the daemon is too old](substrate.md#when-the-daemon-is-too-old)).
- The role's agent does not get your environment variables: name the ones it needs in `env_passthrough` ([Give a role an environment variable](substrate-credentials.md#give-a-role-an-environment-variable)).
- Changing a role's `runs_in` to `"substrate"` means the orchestration must be [approved](project-trust.md) again before it starts.
- A role in Substrate takes part in the team as a local role does: `delegate`, `work-done`, mail and the doorbell work for it, and an orchestrator in Substrate delegates to roles wherever they run. Its agent image must be built from this release of the deck or later; started from an older one, the role goes to `Substrate · link lost` and its pane says to rebuild the agent image.
- In both clients, a role in Substrate shows a `Substrate` badge on its card and its pane, with the link's state after it while the connection is not up ([the badges](substrate.md#run-an-orchestration-role-in-substrate)); the team's local roles show none.
- A role in Substrate has no copy of your project's files yet: its agent starts in an empty folder in its sandbox. [What does not work in Substrate yet](substrate.md#run-an-orchestration-role-in-substrate) lists the rest.

### Declaring the agent behind a launcher command

The deck identifies the agent from the start of `command` (`claude --model opus`, `/usr/local/bin/codex`, `env FOO=1 codex`, `sh -c 'codex …'`), but cannot see what a launcher starts (`devbox run -- codex`, `mise exec -- codex`, `make codex`, `./run-codex.sh`). Such a role, unless it runs Claude Code, which identifies itself when it starts, shows a blank **CLI** column in the desktop app and **No agent** on its TUI card (a Codex role until its first task, an Antigravity role until its first prompt), and gets no doorbell until its integration identifies itself. `dot-agent-deck validate` warns about it. Declare the agent:

```toml
[[orchestrations.roles]]
name = "reviewer"
command = "devbox run -- codex --sandbox workspace-write"
agent = "codex"
description = "Reviews code changes"
```

The value is one of `claude`, `opencode`, `pi`, `codex`, `devin` or `agy`, and wins over `command`. Declare `agy` whenever a launcher starts Antigravity, or the deck shows no **Needs Input** status and types no doorbell for it. An unknown name gives the role no agent at all, and `validate` lists the accepted names.

### Validate your config

```bash
cd your-project
dot-agent-deck validate            # or: dot-agent-deck validate --path your-project
```

| Output | Exit status | Meaning |
|---|---|---|
| `Config is valid.` | 0 | No errors and no warnings. |
| `[warning] '<orchestration>': …` on stderr | 0 | Usable, but probably not what you meant. |
| `[error] '<orchestration>': …` on stderr | non-zero | The orchestration will not open correctly. Fix every error. |
| `No .dot-agent-deck.toml found in <dir>` | non-zero | No file in that directory. |
| a TOML parse error naming the file | non-zero | No orchestration in the file opens. |

Errors:

- `orchestration must have at least 2 roles`
- `orchestration must have exactly one role with start = true`
- `role name is empty or whitespace`, or `role name '…' contains unsafe path characters (../, /, or \)`
- `role '…' has an empty command`
- `duplicate role name '…'`
- `more than one orchestration declares default = true (…)`
- `declares default = true but defines no roles, …`

Warnings:

- `duplicate orchestration name`
- `N orchestrations are defined and none declares default = true, …`
- `worker role '…' has no description — orchestrator won't know its capabilities`
- `role '…': unknown agent '…' …` (an `agent` value the deck does not know)
- `role '…': the deck cannot tell which agent … launches and the role declares no agent …`
- `workspace modes were removed …`: the file has a `[[modes]]` block, which the deck ignores. Delete the block.

An `extends` that names a missing or duplicated orchestration, is empty or forms a cycle, and a new role with no `command`, are parse errors that stop the whole file from loading.

## Role library

Roles are yours to define; the deck imposes no fixed set. When it [generates a config](orchestration.md#quick-setup), the agent starts from these suggestions:

| Role | Description | Suggested `clear` |
|---|---|---|
| `coder` | Implements features, fixes bugs, refactors code | `true` |
| `reviewer` | Reviews code changes for correctness, style, and edge cases | `true` |
| `auditor` | Audits code for security vulnerabilities and unsafe patterns | `true` |
| `tester` | Writes and runs tests; useful for TDD-style flows | `true` |
| `documenter` | Writes and updates documentation only — never modifies source code | `true` |
| `release` | Runs the project's release/PR/merge workflow; never modifies code | `false` |
| `researcher` | Investigates the codebase or external sources to gather context | `true` |

Each suggested `prompt_template` has the worker report to the orchestrator (opening with done, blocked or needs a decision) rather than ask you, stay on the branch its task names, and stage only the files it changed. A `release` role keeps `clear = false` because a release spans several tasks (open the PR, wait for CI, merge).

## Example orchestrations

### Code review pipeline

Orchestrator → coder → reviewer and auditor in parallel → release.

```toml
[[orchestrations]]
name = "dev-flow"

[[orchestrations.roles]]
name = "orchestrator"
command = "claude --model opus"
start = true
prompt_template = """
You coordinate the team. You never implement, review, or audit work yourself.

Workflow:
1. Delegate implementation to coder. Include the relevant spec path.
2. After coder is done, delegate to reviewer and auditor in parallel. Include the files coder changed.
3. If reviewer or auditor flags a blocking issue, re-delegate to coder with the exact finding.
4. Repeat until reviewer and auditor are satisfied.
5. Before delegating to release, summarise what to validate end-to-end and stop until the user confirms.
6. Delegate the release flow to release.

Workers start with no memory of this conversation. Include all context in the task: file paths,
spec paths, error messages, findings.
"""

[[orchestrations.roles]]
name = "coder"
command = "claude --model sonnet"
description = "Implements features, fixes bugs, refactors code"
prompt_template = """
Implement the requested change. Run the project's tests and commit before reporting completion.
"""

[[orchestrations.roles]]
name = "reviewer"
command = "claude"
description = "Reviews code changes for correctness, style, and edge cases"
prompt_template = """
Review the change for correctness, edge cases and missed requirements. Report findings only; do not modify code.
"""

[[orchestrations.roles]]
name = "auditor"
command = "opencode --model gpt-6-luna"   # OpenCode 1.x; OpenCode 2 takes the model from its configuration
description = "Audits code for security vulnerabilities and unsafe patterns"
prompt_template = """
Audit the change for security vulnerabilities and OWASP top-10 class issues. Report findings only; do not modify code.
"""

[[orchestrations.roles]]
name = "release"
command = "claude --model haiku"
clear = false
description = "Runs the project's release flow; never modifies source code"
prompt_template = """
Run the release flow: create branch, push, open PR, wait for CI, merge. Do not modify source code.
"""
```

### TDD cycle

Orchestrator → tester (writes failing tests) → coder (makes them pass) → tester (confirms) → repeat.

```toml
[[orchestrations]]
name = "tdd"

[[orchestrations.roles]]
name = "orchestrator"
command = "claude --model opus"
start = true
prompt_template = """
You run a TDD cycle. You never write code or tests yourself.

Workflow:
1. Delegate to tester to write failing tests for the requested feature.
2. Delegate to coder to implement until the tests pass.
3. Delegate back to tester to confirm the tests pass and coverage is adequate.
4. If tester finds gaps, re-delegate to coder with the specific failing tests.

Include test file paths, the feature spec and which tests fail in every delegation.
"""

[[orchestrations.roles]]
name = "tester"
command = "claude"
description = "Writes and runs tests; useful for TDD-style flows"
prompt_template = """
Write tests first and run them to confirm they fail. Report which tests you wrote and which pass or fail.
"""

[[orchestrations.roles]]
name = "coder"
command = "claude --model sonnet"
description = "Implements features, fixes bugs, refactors code"
prompt_template = """
Implement the minimum code to make the listed failing tests pass. Do not modify the test files.
"""
```

## Several orchestrations in one file

A project can define several `[[orchestrations]]` blocks, for different kinds of work or providers. To run several at once, see [Running several at the same time](orchestration.md#running-several-at-the-same-time).

### Sharing a workflow with `extends`

`extends` makes an orchestration inherit another's roles, so you write only what differs, such as the same team on another provider.

```toml
[[orchestrations]]
name = "mixed"
default = true

[[orchestrations.roles]]
name = "orchestrator"
command = "devbox run agent-orchestrator"
start = true
prompt_template = """
You coordinate the team. …
"""

[[orchestrations.roles]]
name = "coder"
command = "devbox run agent-coder"
description = "Implements features, fixes bugs"

[[orchestrations]]
name = "GPT"
extends = "mixed"

[[orchestrations.roles]]
name = "orchestrator"
command = "devbox run agent-orchestrator-oc"

[[orchestrations.roles]]
name = "coder"
command = "devbox run agent-coder-oc"
```

`GPT` gets both roles with `mixed`'s `start`, `description` and `prompt_template`; only the commands differ.

Rules:

- `extends` names the parent's `name`, anywhere in the file; a block with no `name`, or a name used twice, cannot be a parent.
- Roles are matched by name and keep the parent's order. An omitted key inherits the parent's value, so write `clear = false` or `start = false` to turn an inherited `true` off.
- A role the parent does not have is added at the end and needs its own `command`.
- Chains work (`a` extends `b` extends `c`); a cycle is an error that stops the file from loading.
- `name`, `default` and `extends` are not inherited.

### Which orchestration a schedule opens

When you start an orchestration yourself you choose it in the **Mode** chips (desktop) or Mode field (TUI), and a [dispatcher](dispatcher-mode.md) asks you. `default = true` picks the one opened when nobody is asked: a [schedule](scheduled-tasks.md) whose `shape` names no orchestration, or `dispatch --orchestration=` with an empty value.

```toml
[[orchestrations]]
name = "prd"
default = true
# roles …

[[orchestrations]]
name = "issue"
# roles …
```

- At most one orchestration may set `default = true`, and it must have roles.
- If none sets it, the first orchestration with roles is used, so reordering the blocks changes what every scheduled run opens; `validate` warns about that.
- With a single orchestration the key has no effect.

A dispatcher agent sees the default marked `[default]` in its target list. For a schedule, the "none declares default" warning reaches only the [daemon log](troubleshooting.md#enabling-debug-logs).

