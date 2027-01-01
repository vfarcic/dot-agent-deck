# Schedules

A schedule in DOT Deck (`dot-agent-deck`) runs a prompt on a cron timetable: when it comes due, the deck opens a tab in the schedule's working directory, starts an agent there (or an orchestration, if that directory defines one) and sends it the prompt. Create one with `dot-agent-deck schedule add --name <name> --cron "<cron>" --working-dir <dir> --command <agent> --prompt "<prompt>"`, or with the **schedule** mode of **New agent** in either client. The [reference](#reference) at the end covers the schedules file, the cron syntax and every `dot-agent-deck schedule` subcommand.

Schedules run inside the deck's daemon, not in a client: each daemon runs the schedules in [the schedules file](#the-schedules-file) on its own machine, and only while it runs ([Keep schedules running](#keep-schedules-running)). To have agents work through a repository's open issues, see [Work through a repository's open issues](#work-through-a-repositorys-open-issues).

Both clients create schedules through an authoring agent and show the agents a run starts. Listing, pausing, running now and deleting are in the CLI and the TUI's [Schedules manager](#the-tuis-schedules-manager); the desktop app has no schedule manager. A [deck in a Kubernetes cluster](remote-kubernetes.md) has no schedules: keep them on a deck on your machine or a server.

## Before you start

- **A running daemon.** Starting the TUI (`dot-agent-deck`) starts one; the `schedule` subcommands do not. Check with `dot-agent-deck daemon status`.
- **An agent command**, such as `claude`, `opencode`, `pi`, `codex`, `agy`, or a wrapper that runs one (`devbox run agent`). Any other command runs, but the deck cannot show its status.

## Schedule a prompt with the CLI

This runs every weekday at 09:00 in `~/scheduled/morning-digest`:

```bash
dot-agent-deck schedule add \
  --name morning-digest \
  --cron "0 9 * * MON-FRI" \
  --working-dir ~/scheduled/morning-digest \
  --command claude \
  --prompt "Summarize the GitHub issues opened in the last 24 hours in vfarcic/dot-agent-deck."
```

It writes the schedules file and asks the running daemon to reload it; with no daemon running it prints ``note: wrote <path> but could not reload the daemon (…); it will load on next `daemon serve` ``. Check each step:

1. **The file has it.** `dot-agent-deck schedule list` prints one line per schedule, such as `enabled   morning-digest  cron="0 9 * * MON-FRI"  next=2026-09-30 09:00:00 CEST  shape=config-derived  dir=/home/you/scheduled/morning-digest`.
2. **The daemon has it.** `dot-agent-deck schedule reload` prints `reloaded; registered: <names>`, the enabled schedules the daemon runs. A missing one is disabled or rejected ([When a schedule does not run](#when-a-schedule-does-not-run)).
3. **It works.** `dot-agent-deck schedule run-now --name morning-digest` prints `ran morning-digest` and opens the run in both clients.

The working directory, with any missing parents, is created when the schedule runs.

## Schedule a prompt with an authoring agent

Describe the job to an authoring agent instead: it asks for each field, confirms the schedule with you, then runs `dot-agent-deck schedule add` (or `schedule update` when editing) by the deck's full path. If you let it run commands through a permission rule, write the rule against the path shown in its pane: `Bash(dot-agent-deck schedule:*)` does not match it. It runs the form's **Authoring agent** field, pre-filled from [`default_command`](configuration.md#set-the-command-new-agents-start-with), or `claude`. That field is only the agent you talk to; the schedule's own command is what you tell that agent. When you edit a schedule from the TUI's Schedules manager and `default_command` is not set, the **Edit Schedule** form offers the agent the schedule runs instead: an `opencode run …` schedule opens `opencode`. A schedule whose agent the deck does not recognise falls back to `claude`. You can change the field before you confirm.

- **Desktop app.** Open **New agent**, choose the daemon and a directory, and pick the **schedule** chip under **Mode**. The schedule is written on that daemon's machine ([New Agent](desktop/new-agent.md)).
- **TUI, Schedules manager.** Press `s` on the dashboard (`open_scheduled_tasks` in [Keyboard Shortcuts](keyboard-shortcuts.md)), press `a`, pick a directory, and confirm the **New Schedule** form.
- **TUI, New Agent form.** Press `Ctrl+n`, choose a directory, and cycle **Mode** to **schedule** (`authoring (one-off)`).

## Manage schedules

| Task | Command |
|---|---|
| List schedules | `dot-agent-deck schedule list` |
| Change fields | `dot-agent-deck schedule update --name <name> [--cron …] [--prompt …] …` ([all flags](#dot-agent-deck-schedule-subcommands)) |
| Pause / resume | `dot-agent-deck schedule disable --name <name>` / `enable --name <name>` |
| Run now | `dot-agent-deck schedule run-now --name <name>` |
| Delete | `dot-agent-deck schedule remove --name <name>` |
| Re-read a hand-edited file | `dot-agent-deck schedule reload` |

- **A schedule cannot be renamed**: remove it and add it again.
- **Pause rather than delete** to stop it for a while; `disable` keeps every field.
- **Run now needs an enabled schedule**; on a disabled one it fails with `run-now failed: no schedule named "<name>"`.
- **Changes apply from the next run.** While a reused tab's agent still runs, a changed `working_dir` or `command` waits until that tab is closed. For an orchestration schedule, a changed prompt opens a new orchestration.

### The TUI's Schedules manager

Each row shows the name, a status and the next run time:

| Status | Meaning |
|---|---|
| `live` | Enabled, and something it started is still running. |
| `idle` | Enabled, with nothing running now. |
| `disabled` | Paused (`enabled = false`); next run shows `—`. |
| `refused` | Its last run was refused, as [not approved](#runs-refused-as-not-approved) or because the team's instructions could not be written; the reason shows beneath the list. |

| Key / button | Action |
|---|---|
| `a` / **[Add a]** | Add a schedule through the authoring agent. |
| `Enter` / `e` / **[Edit e]** | Edit the selected schedule with the authoring agent, which saves with `schedule update`. |
| `d`, then `y` / **[Delete d]** | Delete after confirmation. |
| `r` / **[Run now r]** | Run now. The status line says `Starting schedule '<name>'…`, then `Ran schedule '<name>'`, `'<name>' already running — skipped`, `Schedule '<name>' not started: …` with the reason, or `Run-now failed: …`. |
| `t` / **[Toggle t]** | Pause or resume. |
| `j` / `k` (or `↓` / `↑`) | Move the selection; rows can be clicked. |
| `Esc` / `q` / `s` / `S` | Close the manager. |

The manager edits the schedules file on the machine the TUI runs on.

## Choose what a run opens

Without a `shape`, a run reads the `.dot-agent-deck.toml` in `working_dir` itself (not its parents). If it defines an orchestration with roles, the run opens the default one ([Which orchestration a schedule opens](orchestration-config.md#which-orchestration-a-schedule-opens)) and sends the prompt to its orchestrator, and `command` is not used. Otherwise it opens one agent running `command`.

An agent that asks whether to trust a folder on its first run waits forever, since nobody is at its pane: start each role's agent there once yourself and accept first.

| `shape` | What a run opens |
|---|---|
| *(unset)* | Decided from the directory's `.dot-agent-deck.toml`; `schedule list` shows `shape=config-derived`. |
| `single` | One agent running `command`, even where the directory defines orchestrations. |
| `orchestration` | The directory's default orchestration. |
| `orchestration:<name>` | The orchestration with that name. |

```bash
dot-agent-deck schedule update --name morning-digest --shape single
dot-agent-deck schedule update --name morning-digest --shape ""   # back to config-derived
```

A run that opens an orchestration needs it [approved](#runs-refused-as-not-approved). If a `shape` cannot be satisfied when the run comes due, the run is skipped and the reason, with the orchestrations that exist, goes to the [daemon's output](#where-schedule-errors-are-reported).

## Reuse one tab or open a new one per run

- **By default** (`new_tab_per_fire` unset or `false`), a run sends its prompt into the tab the previous run opened, while that tab's agent is still the one the schedule started, so it keeps the previous run's conversation. Otherwise it opens a new tab.
- **`new_tab_per_fire = true`** opens a new tab every run.

An orchestration a run starts is named after the orchestration and its directory, such as `team · my-repo`, shown as the group title in the desktop app and the tab title in the TUI; a second run while the first still runs gets `team · my-repo · 2`.

A run's prompt waits in the agent's inbox, shown as `✉N queued`, then `✉ delivered`, on the desktop tile and the TUI card ([Delivery](orchestration-delivery.md#delivery-in-the-desktop-app-and-the-tui)).

## Work through a repository's open issues

Let an agent pick the issues and start each as a separate unit with [`dot-agent-deck dispatch`](dispatcher-mode.md), in its own worktree, reporting back when done. Two ways:

**Ask a dispatcher.** Start a [dispatcher](dispatcher-mode.md#start-a-dispatcher-pane) in a clone of the repository and tell it, for example, *"check this repository's open issues labelled agent-eligible every hour, and dispatch each one nobody is working on yet as a separate unit, at most three at a time"*.

**Schedule it**, for a timetable that does not depend on a conversation you keep open:

```bash
dot-agent-deck schedule add \
  --name issue-sweep \
  --cron "0 9 * * MON-FRI" \
  --working-dir ~/code/my-repo \
  --command claude \
  --shape single \
  --prompt "Pull the latest main, because each unit starts from the commit checked out here. List this repository's open issues labelled agent-eligible with gh issue list. For each issue that has no open pull request and no agent/dispatch-issue-<number> branch, start a unit with: dot-agent-deck dispatch issue-<number> --single --task 'Work on GitHub issue #<number> and open a pull request.' Start at most three units per run."
```

- `--shape single` keeps the sweep to one agent; its units can still be orchestrations (`--orchestration '<name>'` in the prompt), which need [approving](project-trust.md) first.
- The agent runs unattended, so allow it to run `gh` and `dot-agent-deck dispatch` without asking.
- Leave tab reuse at its default, so the units report back to the agent still running.

Each unit works on branch `agent/dispatch-<name>`; [Dispatcher Mode](dispatcher-mode.md#finish-up) covers cleaning up.

## Keep schedules running

- **Closing a client does not stop schedules**; the daemon keeps running while an enabled schedule exists.
- **Nothing runs while the daemon is stopped**, and missed runs (including sleep over a minute) are not made up.
- **For schedules that must survive a reboot or crash**, run the daemon as a service with `dot-agent-deck daemon install` ([Run the Daemon as a Service](daemon-service.md)).
- **Stopping the daemon stops the agents it runs**; it [brings back those it can](interrupted-work.md#what-comes-back-on-its-own), and each schedule's next run opens a new tab.
- **Time zone**: the daemon's local time; a daylight-saving change skips or repeats runs in that hour.
- **One run at a time per schedule**: a run due while the previous is still starting is skipped, and `run-now` prints `skipped <name>: previous run still active`.

## When a schedule does not run

### Where schedule errors are reported

Apart from refused runs and what `run-now` prints, schedule problems appear only in the daemon's output, as lines starting `[scheduler]`. A background daemon appends them to `daemon.log` in the state directory (`~/.local/state/dot-agent-deck/` by default, `%LOCALAPPDATA%\dot-agent-deck\` on Windows); `dot-agent-deck daemon serve` prints them to its terminal.

```bash
grep '\[scheduler\]' ~/.local/state/dot-agent-deck/daemon.log | tail -20
```

### Runs refused as not approved

A run that would start an orchestration you have not approved as its `.dot-agent-deck.toml` now reads starts nothing. The deck opens the **Review project commands** review in the attached desktop app and TUI (or when one attaches), naming the schedule. An approval [expires](project-trust.md#several-approved-versions) 7 days after the last team using it stops, so a schedule that opens a team less than once a week is refused each time until you approve, unless a team from it keeps running. Approve there, then wait for the next run or use `dot-agent-deck schedule run-now --name <name>` ([Answering the deck's request](project-trust.md#answering-the-decks-request)). If you deny it, runs are refused without asking until the file changes or the daemon restarts. `schedule list` shows `last fire refused at <time>: <message>`, and the [Schedules manager](#the-tuis-schedules-manager) `refused`; the message names an approve command, such as `dot-agent-deck trust approve /home/you/code/demo --orchestration team`, to run from a terminal outside the deck ([Approving Project Commands](project-trust.md)).

### Symptoms

| Symptom | Cause | What to do |
|---|---|---|
| `invalid cron expression: …` | The cron does not parse. | Fix it with [Cron syntax](#cron-syntax). |
| `--command is required: …` | A plain schedule has no `--command`. | Pass `--command`. |
| `a schedule named "<name>" already exists; …` | Names are unique. | Use `schedule update`, or another name. |
| `schedule reload` does not list the schedule | It is disabled, or rejected. | `schedule enable`, or read the `[scheduler] config error …` [log line](#where-schedule-errors-are-reported). |
| `warning: skipped malformed entry…` | An entry is invalid. | Fix it by hand first: `add`, `update`, `remove`, `enable` and `disable` rewrite the file without it. |
| A message naming `[scheduled_tasks.issue_dispatch]` | The deck does not run that kind of entry, and skips it. | Remove it and [have an agent dispatch the issues](#work-through-a-repositorys-open-issues). |
| `run-now` or `reload` fails with a connection error | No daemon is running, or another socket. | Start the TUI or `dot-agent-deck daemon serve`; check `daemon status`. |
| A schedule runs on the wrong days | Day-of-week `1` is Sunday. | Use names (`MON-FRI`); see [Cron syntax](#cron-syntax). |
| A run opened the team instead of one agent | The directory defines orchestrations and there is no `shape`. | `schedule update --name <name> --shape single`. |
| A run opened one agent instead of the team | The directory's config is missing, has no orchestration with roles, or does not parse. | Run `dot-agent-deck validate` there, or set `--shape orchestration` to get an error instead. |
| Nothing opened; log has `[scheduler] task "<name>": spawn failed: shape …` | The `shape` could not be resolved. | Fix the `shape` or the directory's config. |
| Log has `could not create working_dir` | The directory cannot be created. | Fix the path or permissions. |

## Worked examples

### A daily single-agent digest

```toml
[[scheduled_tasks]]
name = "morning-digest"
cron = "0 9 * * MON-FRI"          # 09:00 Monday to Friday, daemon local time
working_dir = "~/scheduled/morning-digest"
command = "claude"
prompt = """
Summarize the GitHub issues opened in the last 24 hours
in vfarcic/dot-ai and vfarcic/dot-agent-deck.
"""
enabled = true
```

The directory has no `.dot-agent-deck.toml`, so each run uses one `claude` agent, reusing its tab.

### A schedule that opens an orchestration

`~/work/release-audit/.dot-agent-deck.toml`:

```toml
[[orchestrations]]
name = "release-audit"
on_demand = true

[[orchestrations.roles]]
name = "orchestrator"
command = "claude"
start = true

[[orchestrations.roles]]
name = "reviewer"
command = "claude"
```

The schedule:

```toml
[[scheduled_tasks]]
name = "weekly-release-audit"
cron = "0 8 * * MON"               # 08:00 every Monday
working_dir = "~/work/release-audit"
command = "claude"                 # required, but not used: the roles' commands are
prompt = "Audit everything merged into main since last Monday and delegate the per-area review."
shape = "orchestration:release-audit"
```

## Reference

### The schedules file

| Platform | Path |
|---|---|
| Linux, macOS | `$XDG_CONFIG_HOME/dot-agent-deck/schedules.toml`, or `~/.config/dot-agent-deck/schedules.toml` when `XDG_CONFIG_HOME` is unset, empty or relative |
| Windows | `%APPDATA%\dot-agent-deck\schedules.toml` |

`DOT_AGENT_DECK_SCHEDULES` replaces the whole path; set it for both the CLI and the daemon, or neither. A missing file means no schedules. The file is written owner-only (`0600` on Unix), since prompts may contain secrets. You can edit it by hand, then run `dot-agent-deck schedule reload`; a later `schedule` command or the Schedules manager rewrites the whole file, dropping comments and expanding `~` and `$VAR` in each `working_dir`. An invalid entry is skipped and reported, and of two entries with one name only one runs.

### `[[scheduled_tasks]]` keys

| Key | Type | Required | Default | Meaning |
|---|---|---|---|---|
| `name` | string | yes | — | Unique name; selects the schedule and identifies the tab a run reuses. |
| `cron` | string | yes | — | When to run; see [Cron syntax](#cron-syntax). |
| `working_dir` | string | yes | — | Where the run opens. `~`, `$VAR` and `${VAR}` are expanded; a relative path is relative to your home. |
| `command` | string | yes | — | The command a single-agent run starts, such as `claude --model opus`. Not used for an orchestration. |
| `prompt` | string | yes | — | Sent to the agent, or to the orchestrator. |
| `shape` | string | no | unset | `single`, `orchestration` or `orchestration:<name>` ([Choose what a run opens](#choose-what-a-run-opens)). |
| `new_tab_per_fire` | boolean | no | `false` | `true` opens a new tab each run instead of reusing the previous run's. |
| `enabled` | boolean | no | `true` | `false` keeps the entry but does not run it. |

### Cron syntax

A `cron` value has 5, 6 or 7 space-separated fields: `minute hour day-of-month month day-of-week`, with an optional leading `second` and trailing `year`.

| Field | Values |
|---|---|
| second, minute | `0`–`59` |
| hour | `0`–`23` |
| day-of-month | `1`–`31` |
| month | `1`–`12` or `JAN`–`DEC` |
| day-of-week | `1`–`7` where **`1` is Sunday** and `7` is Saturday, or `SUN`–`SAT` |
| year | a year, such as `2027` |

Each field takes `*`, a value, a range `a-b`, a list `a,b,c`, and steps `*/n`, `a-b/n`, `a/n`; day fields also take `?`. Names are case-insensitive and work in ranges (`MON-FRI`). Differences from Unix cron:

- **Day-of-week numbers start at 1 for Sunday.** `0` is rejected, and `1-5` means Sunday to Thursday. Prefer names: `MON-FRI`.
- **Day-of-month and day-of-week must both match** when both are restricted: `0 9 1 * MON` runs only on a 1st that is a Monday.
- `L`, `W` and `#` are not supported. `@yearly`, `@monthly`, `@weekly` (00:00 Sunday), `@daily` and `@hourly` are.

| Expression | Runs |
|---|---|
| `0 9 * * MON-FRI` | 09:00, Monday to Friday |
| `0 */2 * * *` | every two hours, on the hour |
| `0 18 * * SAT,SUN` | 18:00 on Saturday and Sunday |

`dot-agent-deck schedule list` prints each next run time, the quickest check of an expression.

### `dot-agent-deck schedule` subcommands

The subcommands that change the file (`add`, `update`, `remove`, `enable`, `disable`) validate, write it, and ask the running daemon to reload. Errors go to stderr with a non-zero exit.

| Subcommand | Flags | Notes |
|---|---|---|
| `add` | `--name`, `--cron`, `--working-dir`, `--prompt`, `--command` (all required); `--new-tab-per-fire <true\|false>`, `--enabled <true\|false>`, `--shape <SHAPE>` | |
| `update` | `--name` (required); any `add` flag | Omitted flags keep their value; `--shape ""` clears the shape. Fails with `no schedule named "<name>"`. |
| `remove`, `enable`, `disable` | `--name <NAME>` | `remove` does not close tabs. |
| `list` | — | Reads the file only; prints `No schedules.` when empty. |
| `run-now` | `--name <NAME>` | Needs a running daemon and an enabled schedule. Prints `ran <name>` or `skipped <name>: previous run still active` (both exit 0), or `not started <name>: <reason>` when nothing was started (exit 1). A run that takes over three seconds to start is reported as `ran`. |
| `reload` | — | Needs a running daemon. Prints `reloaded; registered: <names>`. |

`--new-tab-per-fire` and `--enabled` take a value (`--enabled false`), not a bare flag.

### Environment variables

| Variable | Read by | Effect |
|---|---|---|
| `DOT_AGENT_DECK_SCHEDULES` | CLI, TUI, daemon | Path of the schedules file. |
| `XDG_CONFIG_HOME` | CLI, TUI, daemon (Linux, macOS) | Base of the default path. |
| `DOT_AGENT_DECK_STATE_DIR` | daemon | Where `daemon.log` goes. |
