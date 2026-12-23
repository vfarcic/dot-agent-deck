# Telemetry

DOT Deck (`dot-agent-deck`) can send a metadata-only record of every agent run to an OpenTelemetry backend of your choice. To turn it on, set `OTEL_EXPORTER_OTLP_ENDPOINT` (and your backend's API key in `OTEL_EXPORTER_OTLP_HEADERS`) where the deck's daemon starts, run `dot-agent-deck daemon stop`, and start the deck again: the new daemon starts with the new settings. [Where to set the variables](#where-to-set-the-variables) covers the desktop app, the TUI and a daemon run as a service.

The record says which agent ran where, in which role, how long it worked, when you stepped in, what kinds of shell commands it ran, how long its pull request's CI took, what tokens it used, and how it ended. Over weeks, it shows which agent or model needs the least help, whether a change to your `CLAUDE.md` or skills helped, and how much time goes to tests and CI.

**It is off unless you configure it.** It uses the standard OpenTelemetry variables, so any backend that accepts OTLP over HTTP with credentials in a header works, hosted or your own. Prompts, file contents, agent output and your API key are never sent ([What is never sent](#what-is-never-sent)).

Telemetry behaves the same with the desktop app and the TUI, because the daemon sends it. Every span and attribute is in the [Telemetry Reference](telemetry-reference.md); the separate per-run CPU, memory and disk collector is in [CPU, Memory and Disk per Run](telemetry-resources.md).

## Turn it on

Set an endpoint, and the headers your backend wants, in the environment the **daemon** starts with:

| Variable | What it does |
| --- | --- |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | The backend's OTLP base URL; traces go to it with `/v1/traces` added. Setting it (or the next one) turns telemetry on. |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` | A full URL for traces, used as written. Wins over the one above. |
| `OTEL_EXPORTER_OTLP_HEADERS` | Headers as `key=value,key2=value2`, usually your API key. If `OTEL_EXPORTER_OTLP_TRACES_HEADERS` is set, only that list is sent. |
| `OTEL_EXPORTER_OTLP_PROTOCOL` | `http/protobuf` (default) or `http/json`. `OTEL_EXPORTER_OTLP_TRACES_PROTOCOL` overrides it for traces. With `grpc` the deck logs a warning and sends nothing itself. |
| `OTEL_EXPORTER_OTLP_TIMEOUT` | How long one send may take, retries included, in milliseconds (default 10000). |
| `OTEL_SERVICE_NAME` | The service name the deck's data appears under (default `dot-agent-deck`). |
| `OTEL_RESOURCE_ATTRIBUTES` | Your own `key=value` pairs, added to everything the deck sends, for example `deployment.environment.name=work`. Sent as written, so keep secrets out. |

### Connections

- **Certificates.** An `https` endpoint is checked against the certificates your operating system trusts, so a private certificate authority works once it is in the system's trust store.
- **No client certificates (mutual TLS).** The deck does not read `OTEL_EXPORTER_OTLP_CERTIFICATE`, `OTEL_EXPORTER_OTLP_CLIENT_CERTIFICATE` or `OTEL_EXPORTER_OTLP_CLIENT_KEY`. For such a backend, run an [OpenTelemetry Collector](#trim-what-is-sent) on the same machine, point the deck at `http://127.0.0.1:4318`, and give the Collector the certificates.
- **No redirects.** A redirect fails that send, and the log says so; your headers go only to the URL you configured.
- **Retries.** On HTTP 429, 502, 503 or 504, or when the backend cannot be reached, the deck retries (honouring a `Retry-After` in seconds) until `OTEL_EXPORTER_OTLP_TIMEOUT` runs out, then drops that batch.
- **Dropped spans.** Spans not sent within a few seconds of the daemon stopping are dropped (`telemetry: the final flush ran out of time; spans dropped`). An agent whose usage record cannot be read in that time loses its `agent.run` span (`telemetry: the usage of ended runs could not be read in time; their spans are dropped`); the rest is still sent. Spans the backend rejects are logged as `telemetry: the OTLP backend did not accept every span`; its own diagnostics say why.

### Where to set the variables

The daemon reads these variables once, when it starts, and a running daemon never sees a variable you export later. **After setting or changing them, run `dot-agent-deck daemon stop`; the next time you start the deck, from the desktop app or the TUI, it starts a new daemon that has your new settings.** Stopping ends the running agents; `daemon stop` refuses while it runs agents that would not come back with their conversation, such as orchestration roles, so finish or close those first ([Recycling the daemon](troubleshooting.md#recycling-the-daemon)).

**Desktop app.** A daemon the app starts gets the app's environment, and an app opened from the macOS Dock or Finder, or a Linux application menu, does not see variables exported in your shell profile. Pick one:

- Start the daemon from a terminal that has the variables (`dot-agent-deck daemon serve`, or the TUI), then press **Reconnect** in the app ([How the desktop app gets a daemon](installation.md#how-the-desktop-app-gets-a-daemon)).
- Run the daemon as a service with the variables in it (below); the app finds it running.
- Put them in your login session: on macOS `launchctl setenv <VARIABLE> <value>` per variable, then reopen the app; on Linux desktops whose session takes its environment from systemd, `KEY=value` lines in a file under `~/.config/environment.d/`, then log in again. Every app then sees them, API key included.

**TUI.** Export the variables in the shell you start `dot-agent-deck` from; a TUI that starts a daemon passes its environment on.

**Daemon run as a service.** `dot-agent-deck daemon install` does not copy these variables. Add them as [Run the Daemon as a Service → Credentials and other environment](daemon-service.md#credentials-and-other-environment) describes: a drop-in from `systemctl --user edit dot-agent-deck.service` on Linux (an `EnvironmentFile=` only you can read suits the API key), or the LaunchAgent's `EnvironmentVariables` on macOS. Restarting the service stops its agents.

**Remote hosts and several machines.** Each machine's daemon sends its own runs with its own environment, so set the variables on every machine, pointing at the same backend; `host.name` tells machines apart. On a remote host, a service with the variables in a drop-in is the dependable way.

### Check that it works

Start the daemon with the deck's log on ([Enabling Debug Logs](troubleshooting.md#enabling-debug-logs)). The log has `telemetry: exporting agent-run traces over OTLP` naming the endpoint's host (never your headers). A failing send, such as a wrong API key, logs `telemetry: OTLP export failed` with the HTTP status, at most once a minute; it does not affect your agents.

Then start an agent, let it work, and close it. A run's `agent.run` span is sent when the run ends, so look for it after the agent exits or its pane closes.

## Example: Honeycomb's free plan

Honeycomb's free plan covers one person's agents and needs nothing installed.

1. Sign up at [honeycomb.io](https://www.honeycomb.io/) and create an **ingest API key**.
2. Set the variables where the daemon starts ([Where to set the variables](#where-to-set-the-variables)). For a shell:

   ```bash
   export OTEL_EXPORTER_OTLP_ENDPOINT=https://api.honeycomb.io
   export OTEL_EXPORTER_OTLP_HEADERS="x-honeycomb-team=<your API key>"
   ```

   For the EU region, use `https://api.eu1.honeycomb.io`. For a Linux service, the drop-in is:

   ```ini
   [Service]
   Environment=OTEL_EXPORTER_OTLP_ENDPOINT=https://api.honeycomb.io
   Environment=OTEL_EXPORTER_OTLP_HEADERS=x-honeycomb-team=<your API key>
   ```

3. Run `dot-agent-deck daemon stop` if a daemon is running, start the deck, and run an agent.

The deck's runs appear in a dataset named `dot-agent-deck` (or your `OTEL_SERVICE_NAME`); each agent's own telemetry appears under its own name, such as `claude-code`. Some first queries:

- `WHERE name = agent.run`, `GROUP BY deck.agent`, `VISUALIZE HEATMAP(duration_ms)` — how long runs last, per agent.
- `WHERE name = agent.status AND deck.status in (thinking, working, compacting)`, `GROUP BY deck.run.id`, `VISUALIZE SUM(duration_ms)` — how long each run's agent actually worked. For one pull request, find its runs with `WHERE name = agent.run AND deck.pr.numbers contains ,<number>,`.
- `WHERE name = agent.operation AND deck.operation.end does-not-exist`, `GROUP BY deck.operation.commands`, `VISUALIZE SUM(duration_ms)` — where agents' shell time goes.

To see everything one run did, query all datasets with `WHERE deck.run.id = <id>`: the deck's spans and the agent's own events come back together.

## What the deck sends

Traces with seven kinds of spans, each described in the [Telemetry Reference](telemetry-reference.md):

- [`agent.run`](telemetry-reference.md#agentrun), one per agent run: agent, pane, role, orchestration, repository, branch, pull requests, counts, and [what it used and how it ended](telemetry-reference.md#what-a-run-used-and-how-it-ended) (tokens, cost estimate, `deck.run.end_reason`, `deck.run.termination`);
- [`agent.status`](telemetry-reference.md#agentstatus), one per stretch of time in one status;
- [`agent.operation`](telemetry-reference.md#agentoperation), one per shell command;
- [`agent.ci`](telemetry-reference.md#agentci), one per stretch of CI checks running on the run's pull request;
- [`agent.handoff`](telemetry-reference.md#agenthandoff) and [`agent.handoff.read`](telemetry-reference.md#agenthandoffread), per delegated task and per report the orchestrator read;
- [`daemon.health`](telemetry-reference.md#daemonhealth), about once a minute.

The daemon also sends [its warnings and errors as OTLP log records](telemetry-reference.md#the-daemons-warnings-and-errors), without their text; `OTEL_LOGS_EXPORTER=none` in the daemon's environment stops them while traces keep flowing.

An `agent.run` span's `duration_ms` is how long the pane lived. For the time the agent worked, sum its `agent.status` spans in `thinking`, `working` or `compacting`.

## What is never sent

Some values are yours and are sent as you wrote them: `OTEL_SERVICE_NAME` and `OTEL_RESOURCE_ATTRIBUTES`; orchestration and role names, and the name you give `dot-agent-deck dispatch`; the repository's name (the last part of its `origin` remote); **the branch an agent starts on** (`vcs.ref.head.name`); and the names of skills your skill directories define (`deck.skill.name`). Keep secrets and private text out of them; a branch named after a customer or an unreleased product sends that name. To drop the branch, delete `vcs.ref.head.name` in a Collector ([Trim what is sent](#trim-what-is-sent)).

Apart from those, the deck never sends:

- prompts or anything you type (an intervention is counted, not recorded);
- file contents, agent output, or a pane's screen;
- tool-call arguments, apart from the name of a skill a skill directory defines;
- the text of a delegated task, a report, a message, or a message's subject;
- secrets: API keys, environment variable values, or your OTLP header values (sent only to your endpoint);
- pane titles, status details, working-directory paths, remote URLs, or command lines;
- error messages: a failed run carries a kind of failure from a known list, or `other`;
- the text of the daemon's warnings and errors;
- unrecognised model names, and Codex plans outside the known list.

**The one exception for command lines** is `agent.operation`: at most the program and its first argument of each command, and only when they pass the rules in [Which command, program and word are sent](telemetry-reference.md#which-command-program-and-word-are-sent). To drop even these, delete the `agent.operation` spans in a Collector.

The [resource collector](telemetry-resources.md) sends a worktree's path only with `--send-worktree-paths`. The deck's own log on your machine, when you turn it on, is separate and can record details such as the first line of a command an agent ran. What an agent sends with its own telemetry depends on that agent ([Agents' own telemetry](#agents-own-telemetry)).

## Agents' own telemetry

With telemetry on, the deck passes the daemon's `OTEL_*` variables to every agent it starts, adding the run's `deck.run.id`, `deck.pane.id`, `deck.agent`, `deck.work.id`, orchestration attributes and `host.name` to `OTEL_RESOURCE_ATTRIBUTES`. An agent's own data then joins the deck's run on `deck.run.id`, and `deck.work.id` adds up usage across every run of one piece of work. When the deck learned a run's agent later from its hooks, the agent's own data says `deck.agent` `none`; take the agent from the `agent.run` span.

The deck also switches on each supported agent's own telemetry for each signal that has an endpoint. It never turns on recording of prompts, responses or tool arguments, and leaves a setting you made yourself alone.

| Agent | Sends its own telemetry | Joins the deck's run | How to keep it off |
| --- | --- | --- | --- |
| Claude Code | Yes: metrics and events. | Yes. | `CLAUDE_CODE_ENABLE_TELEMETRY=0` |
| OpenCode | Yes, whenever `OTEL_EXPORTER_OTLP_ENDPOINT` is set: logs and traces. | Yes. | Use `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` instead of the general endpoint. |
| Codex | Yes: traces and metrics; logs stay off. | Yes. | Name an exporter in Codex's own configuration. |
| Devin | Yes: events and metrics. | Expected; not yet confirmed against a signed-in Devin. | `"enabled": false` in the `otel` block of Devin's configuration. |
| Pi | Yes: usage, through the deck's Pi extension. | Yes. | `DOT_AGENT_DECK_PI_TELEMETRY=0` |
| Antigravity | Nothing turned on; not checked. | Not checked. | Not checked. |

Each "keep it off" setting goes in the daemon's environment (or the agent's own configuration where it says so) and leaves the deck's own spans on.

### Claude Code

With `OTEL_EXPORTER_OTLP_ENDPOINT` set, the deck sets `CLAUDE_CODE_ENABLE_TELEMETRY=1`, `OTEL_METRICS_EXPORTER=otlp`, `OTEL_LOGS_EXPORTER=otlp` and `OTEL_EXPORTER_OTLP_PROTOCOL=http/protobuf` for Claude Code, each only when you have not set it. Claude Code then sends metrics (tokens, cost, sessions, lines changed) and events (API requests, tool decisions), tagged with `deck.run.id`; in Honeycomb, events land in a `claude-code` dataset.

**To keep Claude Code's telemetry off while the deck sends its own spans, set `CLAUDE_CODE_ENABLE_TELEMETRY=0` in the daemon's environment.** To send only one signal, set the other's exporter to `none` (for example `OTEL_METRICS_EXPORTER=none`). With only `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` set, Claude Code sends nothing; set `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT` or `OTEL_EXPORTER_OTLP_LOGS_ENDPOINT` to turn one on. The deck does not turn on Claude Code's content switches, such as `OTEL_LOG_USER_PROMPTS` or `OTEL_LOG_TOOL_DETAILS` ([Claude Code's monitoring docs](https://code.claude.com/docs/en/monitoring-usage)); one you set yourself is passed through.

### OpenCode

OpenCode sends its own logs and traces whenever `OTEL_EXPORTER_OTLP_ENDPOINT` is set (checked against OpenCode 1.19.3), under the service name `opencode`; it sends no token or cost metrics. It ignores the traces-only variables, so to leave it out, use `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` instead of the general endpoint. Its `experimental.openTelemetry` setting adds spans that can carry prompt and response text; leave it off unless your backend may hold that.

### Codex

When the deck starts Codex, it adds `-c otel.trace_exporter=…` and `-c otel.metrics_exporter=…` pointing at your endpoint for each signal. Codex reads your headers from `OTEL_EXPORTER_OTLP_HEADERS` (they are not put on the command line) and tags its data with the run's attributes. The deck leaves Codex's **logs** off, because they include tool-call arguments and output; turn them on with `otel.exporter` in Codex's configuration if your backend may hold that.

- Codex is switched on however it is started by name: in a pane, through `devbox run`, from a script, or by another agent in the pane (`codex exec`).
- It is not switched on when started by its full path (such as `/usr/local/bin/codex`), with `PATH` replaced or a directory holding the real Codex put first, or on Windows. Only a standard install is switched on: Codex's own program, the npm launcher, or the Nix or devbox one.
- The deck adds nothing when your Codex `config.toml` (in `CODEX_HOME`, default `~/.codex`) already names an exporter in `[otel]`, when Codex's arguments set `otel` with `-c` or `--config`, when `OTEL_SDK_DISABLED=true`, or with `grpc`. `OTEL_METRICS_EXPORTER=none` keeps its metrics off and still turns on traces. To keep it off entirely, put `trace_exporter = "none"` and `metrics_exporter = "none"` in `[otel]`.
- **Keep credentials out of the endpoint URL.** The endpoint goes on Codex's command line, which other processes can read, so the deck adds nothing for an endpoint with `user:password@` or a query string. Put credentials in `OTEL_EXPORTER_OTLP_HEADERS`.

### Devin

For each Devin run, the deck starts Devin with `--config` pointing at a private copy of your Devin configuration with an `otel` block added (your endpoint, the run's attributes, prompt and tool logging off), removed when the run ends. Devin then sends events and metrics, no traces; `OTEL_LOGS_EXPORTER=none` or `OTEL_METRICS_EXPORTER=none` drops one. It is reached like [Codex](#codex), with the same limits.

An `otel` block already in your Devin configuration is kept; the deck adds only missing resource attributes. **To keep Devin's telemetry off, put `"enabled": false` in that block.** Nothing is added when Devin's arguments pass `--config`, with `OTEL_SDK_DISABLED=true`, or with `grpc`.

### Pi

The deck's Pi extension sends Pi's events when a logs endpoint is set (`OTEL_EXPORTER_OTLP_LOGS_ENDPOINT`, or `OTEL_EXPORTER_OTLP_ENDPOINT`), as log records under the service name `pi`:

- `pi.model_usage` per model reply: model, provider, token counts and Pi's cost estimate;
- `pi.tool_result` per tool call: the tool, whether it succeeded, how long it took;
- `pi.session_start`, `pi.agent_start`, `pi.agent_end` and `pi.session_end`.

They are always sent as OTLP/JSON, so your backend must accept it (Honeycomb and the OpenTelemetry Collector do); with `grpc` nothing is sent. No prompt, reply or tool argument is sent. To keep it off, set `DOT_AGENT_DECK_PI_TELEMETRY=0` in the daemon's environment, or `OTEL_LOGS_EXPORTER=none` (which also keeps Claude Code's events off).

## CPU, memory and disk per run

A separate program, `dot-agent-deck-collector` (Linux only), sends each run's CPU time, memory and process count, and each worktree's disk space, to the same backend, tagged with `deck.run.id`. To see one sample printed instead of sent, run `dot-agent-deck-collector --once --stdout`. Installing and running it: [CPU, Memory and Disk per Run](telemetry-resources.md).

## Trim what is sent

Most backends let you hide a field in queries. To stop a field or span from being stored, send the deck's data through an [OpenTelemetry Collector](https://opentelemetry.io/docs/collector/) and drop it there. A Collector on the same machine forwarding to Honeycomb, with the deck pointed at `OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318`:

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

Drop `host.name` and other resource attributes with the Collector's `resource` processor. Add `'name == "daemon.health"'` to the filter to drop health spans. The deck's warnings and errors arrive as logs, so add a `logs` pipeline to pass them on (or set `OTEL_LOGS_EXPORTER=none`); agents pointed at the same Collector need `logs` and `metrics` pipelines too.

## Turn it off

`OTEL_SDK_DISABLED=true` turns all of the deck's telemetry off. To stop only the deck's spans, unset `OTEL_EXPORTER_OTLP_ENDPOINT` and `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`, or set `OTEL_TRACES_EXPORTER=none`; the daemon's warning and error log records still go out while `OTEL_EXPORTER_OTLP_ENDPOINT` or `OTEL_EXPORTER_OTLP_LOGS_ENDPOINT` is set, unless you also set `OTEL_LOGS_EXPORTER=none`.

With the spans off, the deck adds no telemetry settings to the agents it starts. An agent that reads the endpoint on its own, such as OpenCode, keeps sending while it is set, so unsetting every endpoint variable stops everything. Then run `dot-agent-deck daemon stop` so the next daemon starts without it.

## Sections that moved to other pages

These headings moved to other pages; each keeps a pointer here so older links still land.

### Install the collector

Moved to [CPU, Memory and Disk per Run](telemetry-resources.md#install-the-collector).

### Count detached work exactly (Linux)

Moved to [CPU, Memory and Disk per Run](telemetry-resources.md#count-detached-work-exactly-linux).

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
