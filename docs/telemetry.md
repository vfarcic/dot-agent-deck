# Telemetry

DOT Deck (`dot-agent-deck`) can send a metadata-only record of every agent run to an OpenTelemetry backend of your choice. To turn it on, set `OTEL_EXPORTER_OTLP_ENDPOINT` (and your backend's API key in `OTEL_EXPORTER_OTLP_HEADERS`) in the environment the deck's daemon starts with, then restart the daemon: stop it with `dot-agent-deck daemon stop`, and start a new one from an environment that has the variables, for example by running `dot-agent-deck` in that shell. [Where to set the variables](#where-to-set-the-variables) says how for the desktop app and for a daemon run as a service.

The record says which agent ran in which pane, its role and orchestration, how long it worked, when its status changed, when you stepped in, what kinds of shell commands it ran and how long they took, how long its pull request's CI took, how many tokens it used on which model, and how it ended. Collected over weeks and across machines, it answers questions such as which agent or model finishes a kind of task with the least help from you, whether a change to your `CLAUDE.md` or skills made agents stumble less, or how much of a run's time went to tests and CI.

**It is off unless you configure it.** With no OpenTelemetry endpoint set, the deck sends nothing and behaves as it does without this feature. It uses the standard OpenTelemetry environment variables, so a backend that accepts OTLP over HTTP with its credentials in a header works, hosted or your own ([Connections](#connections)).

The deck sends metadata only. Prompts, file contents, agent output and your API key are not part of it; [What is never sent](#what-is-never-sent) has the full list.

Telemetry behaves the same in the desktop app and in the TUI, because the daemon that runs the agents is what sends it; the clients differ only in [where you set the variables](#where-to-set-the-variables). Every span and attribute is listed in the [Telemetry Reference](telemetry-reference.md), and the separate per-run CPU, memory and disk collector is in [CPU, Memory and Disk per Run](telemetry-resources.md).

## Turn it on

Set an endpoint, and the credentials your backend wants as headers, in the environment the **daemon** starts with:

| Variable | What it does |
| --- | --- |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | The backend's OTLP base URL. The deck sends traces to this URL with `/v1/traces` added. Setting it (or the next one) is what turns telemetry on. |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` | A full URL for traces, used as written. Takes precedence over the one above. |
| `OTEL_EXPORTER_OTLP_HEADERS` | Headers to send, as `key=value,key2=value2`, usually your API key. If `OTEL_EXPORTER_OTLP_TRACES_HEADERS` is set, the deck sends that list instead, and none of the headers from this one. |
| `OTEL_EXPORTER_OTLP_PROTOCOL` | `http/protobuf` (the default) or `http/json`. `OTEL_EXPORTER_OTLP_TRACES_PROTOCOL` overrides it for traces. |
| `OTEL_EXPORTER_OTLP_TIMEOUT` | How long one send may take, retries included, in milliseconds (default 10000). |
| `OTEL_SERVICE_NAME` | The service name the deck's data appears under (default `dot-agent-deck`). Sent as you wrote it. |
| `OTEL_RESOURCE_ATTRIBUTES` | Your own `key=value` pairs, added to everything the deck sends, for example `deployment.environment.name=work`. Sent as you wrote them, so keep secrets and private content out of them. |

The deck does not send its own data over `grpc`. With the protocol set to `grpc`, it logs one warning and sends nothing itself; the agents it starts still get the configuration and can use `grpc` if they support it. Point the deck at your backend's HTTP endpoint instead.

### Connections

- **Certificates.** For an `https` endpoint, the deck checks the backend's certificate against the certificates your operating system trusts. A certificate from your own certificate authority works once that authority is in the system's trust store.
- **No client certificates.** The deck does not read `OTEL_EXPORTER_OTLP_CERTIFICATE`, `OTEL_EXPORTER_OTLP_CLIENT_CERTIFICATE` or `OTEL_EXPORTER_OTLP_CLIENT_KEY`, or their `_TRACES_` forms, so it cannot reach a backend that requires a client certificate (mutual TLS). To send to one, run an [OpenTelemetry Collector](#trim-what-is-sent) on the same machine, point the deck at it over `http://127.0.0.1:4318`, and give the Collector the certificates.
- **No redirects.** If the endpoint answers with a redirect, the deck does not follow it: that send fails, and the log says so. Your headers go to the URL you configured and nowhere else.
- **Retries.** When a send fails because the backend cannot be reached or is busy (HTTP 429, 502, 503 or 504), the deck retries with growing pauses, waiting at least as long as a `Retry-After` in seconds asks, until `OTEL_EXPORTER_OTLP_TIMEOUT` runs out. Any other answer, and a send still failing at the timeout, drops that batch of spans.
- **When the daemon stops**, the deck sends what it still holds for a few seconds at most (less when `dot-agent-deck daemon stop` is waiting on slow agents). Spans it could not send are dropped, and the log says `telemetry: the final flush ran out of time; spans dropped`.
- **Spans the backend turns down.** A backend can accept a send but reject some spans, for example because they were too old. The log then says how many (`telemetry: the OTLP backend did not accept every span`), not why: look at your Collector's or backend's own diagnostics. The deck does not send those spans again.

### Where to set the variables

The daemon reads these variables once, when it starts. A daemon that is already running keeps the environment it started with, so after setting or changing them, stop the daemon with `dot-agent-deck daemon stop` and let the next client start a new one. Stopping ends the running agents: `daemon stop` goes ahead when they will come back with their conversation, and refuses while it runs agents that would start over (other than an idle `clear = true` worker) or not come back, orchestration roles among them, so finish or close those first ([Recycling the daemon](troubleshooting.md#recycling-the-daemon)).

**TUI.** Export the variables in the shell you start `dot-agent-deck` from, or in your shell profile. A TUI that starts a daemon passes its environment to it.

**Desktop app.** A daemon the app starts (with **Start daemon**, or when it restarts the daemon on this machine onto its own version) gets the app's environment, and the app gets your shell's variables only when you launch it from a terminal. An app opened from the macOS Dock or Finder, or from a Linux application menu, does not see variables exported in your shell profile. Pick one:

- Start the daemon yourself from a terminal that has the variables (`dot-agent-deck daemon serve`, or the TUI), then press **Reconnect** in the app ([How the desktop app gets a daemon](installation.md#how-the-desktop-app-gets-a-daemon)).
- Run the daemon as a service and give the variables to the service (next item). The app finds that daemon already running.
- Make the variables part of your login session: on macOS, `launchctl setenv OTEL_EXPORTER_OTLP_ENDPOINT https://api.honeycomb.io` (and the same for each variable), then quit and reopen the app; it lasts until you log out. On Linux desktops whose session takes its environment from systemd, put `KEY=value` lines in a file under `~/.config/environment.d/` and log out and back in. Either way every app you start then sees the variables, your API key included; the service route keeps them to the daemon.

**Daemon run as a service.** A service does not read your shell profile, and `dot-agent-deck daemon install` does not copy these variables into it. Add them the way [Run the Daemon as a Service → Credentials and other environment](daemon-service.md#credentials-and-other-environment) describes: a drop-in from `systemctl --user edit dot-agent-deck.service` on Linux (an `EnvironmentFile=` that only you can read is the better home for the API key), or the `EnvironmentVariables` of the LaunchAgent on macOS. Restarting the service stops its agents.

**Remote hosts and several machines.** Each machine's daemon sends its own runs using its own environment. Set the variables on every machine that should take part, pointing them at the same backend; each run carries the machine's `host.name`, which tells machines apart. On a remote host, running the daemon as a service with the variables in a drop-in is the dependable way, because it does not depend on how your ssh session sets up its environment.

### Check that it works

Start the daemon with the deck's log on ([Enabling Debug Logs](troubleshooting.md#enabling-debug-logs)). With telemetry on, the log has a line `telemetry: exporting agent-run traces over OTLP` naming the endpoint's host (never your headers). If sending fails, for example because the API key is wrong, the log says `telemetry: OTLP export failed` with the HTTP status or the kind of failure, at most once a minute; it does not repeat what the backend wrote back. A failing backend does not affect your agents.

Then start an agent, let it do something, and close it. Spans are sent in batches every few seconds, and a run's `agent.run` span is sent when the run ends, so look for it in the backend after the agent exits or its pane closes.

## Example: Honeycomb's free plan

Honeycomb's free plan is enough for the volume one person's agents produce, and needs nothing installed.

1. Sign up at [honeycomb.io](https://www.honeycomb.io/) and create an **ingest API key** for your environment.
2. Set the variables where the daemon starts ([Where to set the variables](#where-to-set-the-variables)). For a shell:

   ```bash
   export OTEL_EXPORTER_OTLP_ENDPOINT=https://api.honeycomb.io
   export OTEL_EXPORTER_OTLP_HEADERS="x-honeycomb-team=<your API key>"
   ```

   For a Honeycomb team in the EU region, use `https://api.eu1.honeycomb.io`. For a Linux service, the drop-in is:

   ```ini
   [Service]
   Environment=OTEL_EXPORTER_OTLP_ENDPOINT=https://api.honeycomb.io
   Environment=OTEL_EXPORTER_OTLP_HEADERS=x-honeycomb-team=<your API key>
   ```

3. Stop the daemon if one is running (`dot-agent-deck daemon stop`), start the deck, and run an agent.

The deck's runs appear in a dataset named `dot-agent-deck` (or your `OTEL_SERVICE_NAME`). Each agent that sends its own telemetry appears under its own service name, for example `claude-code`. Some first queries in the deck's dataset:

- `WHERE name = agent.run`, `GROUP BY deck.agent`, `VISUALIZE HEATMAP(duration_ms)` — how long runs take, per agent.
- `WHERE name = agent.status AND deck.status in (thinking, working, compacting)`, `GROUP BY deck.run.id`, `VISUALIZE SUM(duration_ms)` — how long each run's agent actually worked (an `agent.run` span's own `duration_ms` is how long its pane lived, waiting and idle included). To put a pull request's cost next to it, find its runs with `WHERE name = agent.run AND deck.pr.numbers contains ,<number>,` and take their `deck.run.id`.
- `WHERE name = agent.run`, `GROUP BY deck.role`, `VISUALIZE AVG(deck.interventions.count)` — which roles need you most.
- `WHERE name = agent.status AND deck.status = waiting`, `GROUP BY host.name`, `VISUALIZE SUM(duration_ms)` — time spent waiting for your input, such as a permission prompt, per machine (`blocked` is time stopped by a provider's usage or credit limit).
- `WHERE name = agent.operation AND deck.operation.end does-not-exist`, `GROUP BY deck.operation.commands`, `VISUALIZE SUM(duration_ms)` — where agents' shell time goes, for example `cargo test` against `cargo build`. Grouping by `deck.operation.commands` keeps `cargo fmt && cargo test` apart from a plain `cargo fmt`, and leaving out spans with `deck.operation.end` leaves out commands whose end the deck never saw.
- `WHERE name = agent.ci AND deck.ci.result exists`, `GROUP BY deck.ci.result`, `VISUALIZE HEATMAP(duration_ms)` — how long CI takes on the pull requests agents open; compare two periods to see what a change to your CI setup did.
- `WHERE name = agent.operation AND deck.operation.end does-not-exist`, `GROUP BY deck.role`, `VISUALIZE SUM(duration_ms)` — which roles spend the most time in shell commands. Status, operation and CI spans carry the run's agent, role and orchestration, so this needs no join to `agent.run`; when a run learned its agent from its hooks, take the agent from its `agent.run` span, joined on `deck.run.id`.

To see everything one run did, take its `deck.run.id` from an `agent.run` span and query all datasets in the environment with `WHERE deck.run.id = <that id>`: the deck's spans and the agent's own events come back together.

## What the deck sends

The deck sends traces with seven kinds of spans, each described attribute by attribute in the [Telemetry Reference](telemetry-reference.md):

- [`agent.run`](telemetry-reference.md#agentrun), one per agent run, with its agent, pane, role and orchestration, repository and branch, pull requests, counts of status changes, interventions, shell commands and CI rounds, [what it used and how it ended](telemetry-reference.md#what-a-run-used-and-how-it-ended) (tokens, cost estimate, Codex allowance, `deck.run.end_reason`, `deck.run.termination`), and events for status changes, interventions, skills loaded and CI changes;
- [`agent.status`](telemetry-reference.md#agentstatus), one per stretch of time in one status;
- [`agent.operation`](telemetry-reference.md#agentoperation), one per shell command the agent ran;
- [`agent.ci`](telemetry-reference.md#agentci), one per stretch of time the run's pull request had CI checks running;
- [`agent.handoff`](telemetry-reference.md#agenthandoff) and [`agent.handoff.read`](telemetry-reference.md#agenthandoffread), one per task an orchestrator delegated and per report it read;
- [`daemon.health`](telemetry-reference.md#daemonhealth), about once a minute, on the daemon's own health.

The daemon also sends [its warnings and errors as OTLP log records](telemetry-reference.md#the-daemons-warnings-and-errors), without their text; set `OTEL_LOGS_EXPORTER=none` in the daemon's environment to stop those log records while traces keep flowing.

**An `agent.run` span's `duration_ms` is how long the agent's pane lived, not how long the agent worked.** For the time an agent worked, add up the `duration_ms` of the run's `agent.status` spans whose `deck.status` is `thinking`, `working` or `compacting`.

## What is never sent

The deck builds what it sends from the attributes in the [Telemetry Reference](telemetry-reference.md). Some values are yours, and the deck sends them as you wrote them:

- `OTEL_SERVICE_NAME` and `OTEL_RESOURCE_ATTRIBUTES`;
- the orchestration and role names from your configuration, and the name you give `dot-agent-deck dispatch`;
- your repository's name (the last part of its `origin` remote);
- **the name of the branch an agent starts on** (`vcs.ref.head.name`);
- the names of the skills defined in your skill directories (`deck.skill.name`).

Do not put a secret or private content in any of them. Branch names in particular can carry private text: a branch named after a customer, an unreleased product or a security fix sends that name to your backend. To keep them out, delete `vcs.ref.head.name` in a Collector ([Trim what is sent](#trim-what-is-sent)). Apart from those, the deck never sends:

- prompts, or anything you type into an agent (an intervention is counted, not recorded);
- file contents, agent output, or the screen of a pane;
- tool-call arguments, or anything else from an agent's tool calls, apart from the name of a skill a skill directory defines;
- the text of a delegated task, a worker's report or any other message, or a message's subject;
- secrets: API keys, the values of environment variables, and the values of your OTLP headers (those go to the endpoint you configured as headers, and to nothing else, and the deck does not write them to its log);
- pane titles, status details, working-directory paths, remote URLs, or command lines;
- an agent's error messages: a failed run carries the kind of failure from a known list, or `other`;
- the text of the daemon's own warnings and errors, or the values they name: those records carry only where the daemon logged and how severe it was;
- other names you chose: a model name is sent only when the deck recognises it as a known model's name, and a Codex plan only from the plans Codex is known to report.

**The one exception for command lines** is `agent.operation`: for each command in a shell command line, and for the command a listed wrapper runs, at most the name of the program and its first argument (for Codex, the program of one command only), and only when they pass the rules in [Which command, program and word are sent](telemetry-reference.md#which-command-program-and-word-are-sent). When a command fails them, the span says why with values from fixed lists, never taken from the command. Nothing else from the command line is sent, and the deck's telemetry does not log it. To drop even these, delete the `agent.operation` spans in a Collector ([Trim what is sent](#trim-what-is-sent)).

The [resource collector](telemetry-resources.md), a separate program you run yourself, sends a worktree's path only when you start it with `--send-worktree-paths` ([What it sends](telemetry-resources.md#what-it-sends)).

This covers what the **deck** sends to your backend. The deck's own log on your machine, when you turn it on, is separate: it can record details of agents' tool calls, such as the first line of a command an agent ran ([Enabling Debug Logs](troubleshooting.md#enabling-debug-logs)). What an agent sends with its own telemetry is decided by that agent and its settings ([Agents' own telemetry](#agents-own-telemetry)).

## Agents' own telemetry

Agents send their own telemetry too: token use, cost, model, tool decisions. With telemetry on, the deck gives every agent it starts the daemon's `OTEL_*` variables unchanged, except `OTEL_RESOURCE_ATTRIBUTES`, which becomes your own value (if any) plus `deck.run.id`, `deck.pane.id`, `deck.agent`, `deck.work.id` where the run has one, the orchestration attributes where the run has them, `host.name` and `deck.telemetry.schema_version`. An agent that puts those attributes on its data sends it tagged with the run's `deck.run.id`, so you can join the two in the backend; `deck.work.id` lets you add up an agent's own usage across every run of one piece of work, such as all the roles of an orchestration. These are the values the deck had when it started the agent, so when the deck learns a run's agent from its hooks later, the agent's own data keeps `deck.agent` `none`: take the agent from the run's `agent.run` span, joined on `deck.run.id`.

The deck also switches on each supported agent's own telemetry, with no setup from you, for the signals your configuration gives a destination: an agent sends a signal only when you have set an endpoint it reads for that signal. With only `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` set, for example, Codex sends its traces and the other agents send nothing of their own. This works whether you start the agent directly in a pane or through a script or launcher that finds it on your `PATH`, such as `devbox run` (the [Codex](#codex) section has the limits). The deck does not turn on an agent's recording of prompts, responses, tool arguments or tool output, and it leaves alone a setting you made yourself, in the environment or in the agent's own configuration.

| Agent | Sends its own telemetry | Joins the deck's run | How to keep it off |
| --- | --- | --- | --- |
| Claude Code | Yes: the deck turns on its metrics and events. | Yes: Claude Code puts `OTEL_RESOURCE_ATTRIBUTES` on every metric and event. | `CLAUDE_CODE_ENABLE_TELEMETRY=0` |
| OpenCode | Yes, whenever `OTEL_EXPORTER_OTLP_ENDPOINT` is set: its logs and traces. | Yes: OpenCode puts `OTEL_RESOURCE_ATTRIBUTES` on what it sends. | Use `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` instead of the general endpoint. |
| Codex | Yes: the deck turns on its traces and metrics; its logs stay off. | Yes. | Name an exporter in Codex's own configuration. |
| Devin | Yes: the deck gives each Devin run a configuration that turns on its events and metrics. | Yes, by the configuration the deck writes; not yet confirmed against a signed-in Devin. | `"enabled": false` in the `otel` block of Devin's configuration, or `OTEL_LOGS_EXPORTER=none` and `OTEL_METRICS_EXPORTER=none`. |
| Pi | Yes: the deck's Pi extension sends Pi's usage. | Yes. | `DOT_AGENT_DECK_PI_TELEMETRY=0` |
| Antigravity | The deck turns nothing on for `agy`. Whether `agy` sends anything from the `OTEL_*` variables it is given has not been checked. | Not checked. | Not checked. |

Each agent's data appears under its own service name, for example `claude-code` or `pi`. Each "keep it off" setting goes in the daemon's environment, or in the agent's own configuration where it says so, and leaves the deck's own spans on.

### Claude Code

With telemetry on and `OTEL_EXPORTER_OTLP_ENDPOINT` set, the deck sets `CLAUDE_CODE_ENABLE_TELEMETRY=1`, `OTEL_METRICS_EXPORTER=otlp`, `OTEL_LOGS_EXPORTER=otlp` and `OTEL_EXPORTER_OTLP_PROTOCOL=http/protobuf` for the Claude Code agents it starts, each only when you have not set it yourself. Claude Code then sends its metrics (tokens, cost, sessions, lines changed) and events (API requests with model and cost, tool decisions and results), tagged with the run's `deck.run.id`. In Honeycomb its events land in a `claude-code` dataset and its metrics in the environment's metrics dataset.

**To keep Claude Code's telemetry off while the deck sends its own, set `CLAUDE_CODE_ENABLE_TELEMETRY=0` in the daemon's environment**; the deck leaves a value you set alone. To send only one of its signals, set the other exporter to `none` (for example `OTEL_METRICS_EXPORTER=none`). Claude Code's traces stay off unless you turn on its beta tracing as its docs describe.

If you set only `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`, the deck leaves Claude Code's metrics and events off. To have it turn on just one, set its own endpoint, `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT` or `OTEL_EXPORTER_OTLP_LOGS_ENDPOINT`. The protocol the deck sets is `http/protobuf` even when `OTEL_EXPORTER_OTLP_TRACES_PROTOCOL` names another (that variable is for traces only); set `OTEL_EXPORTER_OTLP_PROTOCOL` yourself to choose Claude Code's.

The deck does not turn on Claude Code's content switches (`OTEL_LOG_USER_PROMPTS`, `OTEL_LOG_TOOL_DETAILS` and the others in [Claude Code's monitoring docs](https://code.claude.com/docs/en/monitoring-usage)), so by default Claude Code sends no prompt text and no tool arguments. If you set one of them yourself in the daemon's environment, the deck passes it through, and Claude Code then sends that content.

### OpenCode

OpenCode sends its own logs and traces whenever `OTEL_EXPORTER_OTLP_ENDPOINT` is set (checked against OpenCode 1.19.3), to that URL plus `/v1/logs` and `/v1/traces`, with the headers from `OTEL_EXPORTER_OTLP_HEADERS`, tagged with `OTEL_RESOURCE_ATTRIBUTES`, under the service name `opencode`. It does not read the traces-only endpoint, protocol or timeout variables, so set `OTEL_EXPORTER_OTLP_ENDPOINT` rather than `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` if you want OpenCode's data too, and leave it unset if you do not.

What OpenCode sends does not include token or cost metrics. OpenCode's `experimental.openTelemetry` setting in `opencode.json` adds spans for each model call, which can carry prompt and response text; leave it off unless your backend may hold that. Third-party OpenCode plugins add Claude-Code-style metrics, for example [opencode-plugin-otel](https://github.com/devtheops/opencode-plugin-otel). The deck does not install one; check a plugin's README for whether it tags its data with `OTEL_RESOURCE_ATTRIBUTES` before relying on the join.

### Codex

Codex sends telemetry only when its configuration names an exporter, so when the deck starts Codex it adds `-c otel.trace_exporter=…` and `-c otel.metrics_exporter=…` to the Codex command, each pointing at your endpoint for that signal (`OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` or `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT`, else `OTEL_EXPORTER_OTLP_ENDPOINT` with `/v1/traces` or `/v1/metrics` added) over `http/protobuf`, or `http/json` if that is your protocol. Codex reads your headers from `OTEL_EXPORTER_OTLP_HEADERS` and tags what it sends with `OTEL_RESOURCE_ATTRIBUTES`, so its traces and metrics join the deck's run. Your headers are not put on the command line. The command your pane shows and saves is the one you configured; the additions go in front of your own arguments, on the Codex process only.

The deck leaves Codex's **logs** off, because Codex's log events include the arguments and part of the output of each tool call. Turn them on yourself with `otel.exporter` in Codex's configuration if your backend may hold that.

**How Codex is reached.** The deck puts a directory of its own, `telemetry/bin` in the deck's state directory, first on the `PATH` of every agent it starts, whether telemetry is on or not (you see it at the front of `PATH` inside the deck's panes; it is also how the deck brings an agent back after a restart, [Interrupted work](interrupted-work-restore.md#warned-while-it-runs)). With telemetry off, its programs run the real agent with your arguments unchanged and send nothing. With telemetry on, its `codex` and `devin` switch on that agent's telemetry and then run the next one on your `PATH`, decided from the environment Codex really starts with, so a script that sets `CODEX_HOME` or exports `OTEL_TRACES_EXPORTER=none` before running `codex` is respected. So:

- Codex is switched on however it is started by name: directly in a pane, through `devbox run`, or a script of yours that runs `codex`. A Codex or Devin that another agent starts inside a pane, such as Claude Code running `codex exec`, is switched on too and carries that pane's `deck.run.id`.
- A script that runs Codex by its full path (such as `/usr/local/bin/codex`), sets `PATH` to a new value, or puts a directory holding the real Codex in front of the deck's (such as `export PATH=/opt/codex/bin:$PATH`) runs the real Codex directly, which gets nothing. So does an agent started with no `PATH` variable at all.
- Only a `codex` installed in a standard way is switched on: Codex's own program, the launcher npm installs, or the one Nix or devbox installs. Any other `codex` found first, such as a script of your own, starts without the additions. A customised launcher in one of those standard places that changes `CODEX_HOME` or an `OTEL_` variable after it starts may get telemetry it meant to change: set telemetry up in Codex's own configuration, or start Codex by the launcher's full path.
- If the deck program that wrote the directory is gone (for example a development build you deleted while its daemon runs), an agent you start by name runs as it is, and the deck warns that it will not come back after a restart.
- On Windows the deck does not switch on Codex's or Devin's telemetry; name the exporters in Codex's own configuration.

The deck adds nothing when your Codex configuration (`config.toml` in `CODEX_HOME`, by default `~/.codex`) already names an exporter in its `[otel]` table, when Codex's arguments already set something under `otel` with `-c` or `--config`, when `OTEL_SDK_DISABLED=true`, when `CODEX_HOME` (or `HOME`, when `CODEX_HOME` is not set) is not an absolute path, or when your protocol is `grpc`. A signal whose exporter variable is set to something other than `otlp` gets nothing: `OTEL_METRICS_EXPORTER=none` keeps Codex's metrics off and still turns on its traces. To keep Codex's telemetry off entirely, put `trace_exporter = "none"` and `metrics_exporter = "none"` in the `[otel]` table of Codex's configuration.

**Keep credentials out of the endpoint URL.** The endpoint goes on Codex's command line, which other processes on your machine can read, so the deck adds nothing for an endpoint with a `user:password@` part or a query string. Put credentials in `OTEL_EXPORTER_OTLP_HEADERS`; an endpoint whose path carries a token cannot be told apart, so do not use one.

### Devin

Devin sends telemetry only when its user configuration names an endpoint, and it does not read `OTEL_RESOURCE_ATTRIBUTES`. So for each Devin run the deck writes a private copy of your Devin configuration (`config.json` under `$XDG_CONFIG_HOME/devin` or `~/.config/devin`) with an `otel` block added, and starts Devin with `--config` pointing at it. The block holds your endpoint, the run's resource attributes, and `disable_user_prompt_logging` and `disable_tool_logging` set to `true`, because Devin otherwise records prompts, responses and tool arguments. Devin then sends its events and metrics over `http/protobuf`, with your headers from `OTEL_EXPORTER_OTLP_HEADERS`; it sends no traces, so a traces-only endpoint gives Devin nothing to send. With `OTEL_LOGS_EXPORTER=none` the block names only the metrics endpoint, with `OTEL_METRICS_EXPORTER=none` only the events (logs) endpoint, and with both the run gets no block.

The copy does not contain your OTLP header variables, but it holds whatever your Devin configuration holds. Only you can read it, and the deck removes it when the run ends (or, after a crash, when a daemon next starts after that Devin has exited). The deck reaches Devin the way it reaches [Codex](#codex), with the same limits, reading `XDG_CONFIG_HOME`, `HOME` and the exporter variables from the environment Devin really starts with: a script that sets `XDG_CONFIG_HOME=/other` before running `devin` gets a copy of `/other/devin/config.json`.

If your Devin configuration already has an `otel` block, the deck keeps it as you wrote it, endpoint included, and adds only the resource attributes it lacks. **To keep Devin's telemetry off, put `"enabled": false` in that block.** Nothing is added either when Devin's arguments already pass `--config`, when `OTEL_SDK_DISABLED=true`, or when your protocol is `grpc`, and no new block is written for an endpoint with a `user:password@` part or a query string.

That Devin's data carries the run's `deck.run.id` follows from Devin's documentation; it has not yet been checked against a signed-in Devin. If its data in your backend has no `deck.run.id`, the deck's `agent.run` span (agent `devin`, pane, start and end time) is what you have for those runs.

### Pi

Pi has no OpenTelemetry export of its own, so the deck's Pi extension, which the deck installs for Pi, sends it. With telemetry on and a logs endpoint (`OTEL_EXPORTER_OTLP_LOGS_ENDPOINT`, or `OTEL_EXPORTER_OTLP_ENDPOINT` with `/v1/logs` added), it sends one log record per event under the service name `pi`, with your headers, tagged with the run's resource attributes:

- `pi.model_usage` for each reply from the model: the model, the provider, the input, output and cache token counts, and the cost Pi estimates;
- `pi.tool_result` for each tool call: the tool's name, whether it succeeded, and how long it took;
- `pi.session_start`, `pi.agent_start`, `pi.agent_end` and `pi.session_end`.

Pi's records are always sent as OTLP/JSON (`application/json`), even when the protocol is `http/protobuf`, so your backend must accept OTLP/JSON (Honeycomb and the OpenTelemetry Collector do); with `grpc` the deck does not switch Pi's export on. It does not send a prompt, a reply, a tool's arguments or a tool's output, and like the deck it does not follow redirects. A slow or down backend does not affect Pi: when Pi exits, it waits at most two seconds for the last batch.

To keep it off, set `DOT_AGENT_DECK_PI_TELEMETRY=0` in the daemon's environment, or `OTEL_LOGS_EXPORTER=none`, which also keeps Claude Code's events off. `OTEL_SDK_DISABLED=true` or `OTEL_LOGS_EXPORTER=none` in one Pi agent's own environment, for example set by a script that starts Pi, keeps that agent's telemetry off.

## CPU, memory and disk per run

The deck's spans say what each run did, not what it cost the machine. A separate program, `dot-agent-deck-collector` (Linux only), sends each run's CPU time, memory and process count, and each worktree's disk space, to the same backend, tagged with the run's `deck.run.id`. To see one sample printed instead of sent, run `dot-agent-deck-collector --once --stdout`. Installing it, running it as a service, its options and its figures are in [CPU, Memory and Disk per Run](telemetry-resources.md).

### Install the collector

Moved: see [Install the collector](telemetry-resources.md#install-the-collector).

### Count detached work exactly (Linux)

Moved: see [Count detached work exactly (Linux)](telemetry-resources.md#count-detached-work-exactly-linux).

## Trim what is sent

The deck sends everything in the [Telemetry Reference](telemetry-reference.md) on purpose: while it is not yet clear which signals matter, it is easier to drop a field later than to wish you had it. Trim in your backend or on the way to it, without changing the deck.

Most backends let you ignore or hide a field in queries. To stop a field or span from being stored at all, send the deck's data through an [OpenTelemetry Collector](https://opentelemetry.io/docs/collector/) and drop it there. A Collector on the same machine, forwarding to Honeycomb, with the deck pointed at it (`OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318`):

```yaml
receivers:
  otlp:
    protocols:
      http:
        endpoint: 127.0.0.1:4318

processors:
  # Drop span attributes you do not want stored.
  attributes/trim:
    actions:
      - key: vcs.repository.name
        action: delete
      - key: vcs.ref.head.name
        action: delete
      - key: deck.orchestration.name
        action: delete
      # A command's first argument: all three carry one.
      - key: deck.operation.word
        action: delete
      - key: deck.operation.commands
        action: delete
      - key: deck.operation.wrapped.word
        action: delete
  # A skill's name is on an event, which the attributes processor does not reach.
  transform/trim:
    error_mode: ignore
    trace_statements:
      - context: spanevent
        statements:
          - delete_key(attributes, "deck.skill.name")
  # Drop whole spans: here, the per-status and per-command spans.
  filter/trim:
    error_mode: ignore
    traces:
      span:
        - 'name == "agent.status"'
        - 'name == "agent.operation"'

exporters:
  otlphttp/honeycomb:
    endpoint: https://api.honeycomb.io
    headers:
      x-honeycomb-team: ${env:HONEYCOMB_API_KEY}

service:
  pipelines:
    traces:
      receivers: [otlp]
      processors: [attributes/trim, transform/trim, filter/trim]
      exporters: [otlphttp/honeycomb]
```

`host.name` and the other resource attributes are dropped with the Collector's `resource` processor instead of `attributes`. To drop the `daemon.health` spans, add `'name == "daemon.health"'` to the filter. The deck's own warnings and errors arrive as logs, so a Collector that should pass them on needs a `logs` pipeline too (or set `OTEL_LOGS_EXPORTER=none` to stop them at the daemon), and agents pointed at the same Collector need `logs` and `metrics` pipelines for their own data.

## Turn it off

`OTEL_SDK_DISABLED=true` turns all of the deck's telemetry off, from the daemon's next start. Narrower switches stop only the deck's spans:

- unset `OTEL_EXPORTER_OTLP_ENDPOINT` and `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`;
- set `OTEL_TRACES_EXPORTER=none`.

With only the spans off, the daemon's [warning and error log records](telemetry-reference.md#the-daemons-warnings-and-errors) are still sent while `OTEL_EXPORTER_OTLP_ENDPOINT` or `OTEL_EXPORTER_OTLP_LOGS_ENDPOINT` is set; set `OTEL_LOGS_EXPORTER=none` too, or use `OTEL_SDK_DISABLED=true`.

With the spans off, the deck adds no telemetry to how it starts agents: no telemetry variables, no Codex or Devin additions, and the Pi extension stays quiet, so each agent's telemetry goes back to whatever you set yourself. (The deck's `telemetry/bin` directory stays first on agents' `PATH`, with a few bookkeeping variables the deck uses to restore conversations, but its programs only run the real agent.) An agent that reads the endpoint on its own, such as OpenCode, keeps sending while the endpoint is still set, so unsetting the endpoints (`OTEL_EXPORTER_OTLP_LOGS_ENDPOINT` too, if you set it) is the way to stop everything. Then stop the daemon (`dot-agent-deck daemon stop`) so the next one starts without it.

## Sections that moved to other pages

These headings moved to other pages; each keeps a pointer here so older links still land.

### Resource attributes (on everything the deck sends)

Moved to [Telemetry Reference](telemetry-reference.md#resource-attributes-on-everything-the-deck-sends).

### `agent.run`

Moved to [Telemetry Reference](telemetry-reference.md#agentrun).

### What a run used and how it ended

Moved to [Telemetry Reference](telemetry-reference.md#what-a-run-used-and-how-it-ended).

### `agent.status`

Moved to [Telemetry Reference](telemetry-reference.md#agentstatus).

### `agent.operation`

Moved to [Telemetry Reference](telemetry-reference.md#agentoperation).

### Why a command has no program

Moved to [Telemetry Reference](telemetry-reference.md#why-a-command-has-no-program).

### `agent.ci`

Moved to [Telemetry Reference](telemetry-reference.md#agentci).

### `agent.handoff`

Moved to [Telemetry Reference](telemetry-reference.md#agenthandoff).

### `agent.handoff.read`

Moved to [Telemetry Reference](telemetry-reference.md#agenthandoffread).

### `daemon.health`

Moved to [Telemetry Reference](telemetry-reference.md#daemonhealth).

### The daemon's warnings and errors

Moved to [Telemetry Reference](telemetry-reference.md#the-daemons-warnings-and-errors).

### Turn it on

Moved to [Run the collector](telemetry-resources.md#run-the-collector) in CPU, Memory and Disk per Run.

### Configuration

Moved to [CPU, Memory and Disk per Run](telemetry-resources.md#configuration).

### Read the figures

Moved to [CPU, Memory and Disk per Run](telemetry-resources.md#read-the-figures).

### What it misses, and what it costs

Moved to [CPU, Memory and Disk per Run](telemetry-resources.md#what-it-misses-and-what-it-costs).

### What it sends

Moved to [CPU, Memory and Disk per Run](telemetry-resources.md#what-it-sends).

### Whose processes

Moved to [CPU, Memory and Disk per Run](telemetry-resources.md#whose-processes).

### macOS

Moved to [CPU, Memory and Disk per Run](telemetry-resources.md#macos).
