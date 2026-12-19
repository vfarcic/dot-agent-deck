# CPU, Memory and Disk per Run

`dot-agent-deck-collector`, a separate program that ships with DOT Deck (`dot-agent-deck`), sends each agent run's CPU time, memory and number of processes every 15 seconds, and the disk space of each worktree a run works in every 5 minutes, as OpenTelemetry metrics to the same backend as the deck's [telemetry](telemetry.md). Install it and run `dot-agent-deck-collector --once --stdout` to see one sample; run it as a service to keep it sending. It works on Linux only.

Each figure carries the run's `deck.run.id`, so in the backend it sits next to the run's `agent.run` span: on a busy machine it tells you which run burns CPU, holds memory or fills the disk. You run one collector per machine; it covers every deck you run there as the same user and changes nothing about how the deck behaves. Neither the desktop app nor the TUI shows its figures.

## Install the collector

- **Release binary.** Each release carries `dot-agent-deck-collector-linux-amd64` and `dot-agent-deck-collector-linux-arm64` beside the deck's binaries, in the same `checksums.txt`. Download it as [Download Binary](installation.md#download-binary) describes, saved as `dot-agent-deck-collector`:

  ```bash
  ASSET=dot-agent-deck-collector-linux-amd64   # or dot-agent-deck-collector-linux-arm64
  curl -fsSL -o ~/.local/bin/dot-agent-deck-collector \
    "https://github.com/vfarcic/dot-agent-deck/releases/latest/download/$ASSET"
  chmod +x ~/.local/bin/dot-agent-deck-collector
  ```

- **Homebrew** on Linux: `brew install dot-agent-deck` (or `dot-agent-deck-beta`) installs it next to `dot-agent-deck`; if yours has none, `brew upgrade` adds it. On macOS the formula installs only the deck.
- **Nix.** The package installs it next to `dot-agent-deck`.
- **Build from source.** `cargo build --release --locked` builds `target/release/dot-agent-deck-collector`; copy it onto your `PATH`.

**Upgrading.** Upgrading the deck from the desktop app, the TUI or `dot-agent-deck upgrade` also upgrades a collector in the same directory as that `dot-agent-deck`. The systemd service below is restarted; a collector you started yourself keeps the old version until you restart it. In a directory you cannot write, the upgrade shows the `sudo` command that installs it. A collector older than a CLI that is already up to date is offered on its own, so a collector upgrade that failed can be run again. Homebrew and Nix upgrade it with the package; a collector anywhere else is left alone and named in the result. [The resource collector after an upgrade](upgrading.md#the-resource-collector-after-an-upgrade) lists what the result can say.

## Run the collector

Run it as the user who runs your decks, with the same `OTEL_EXPORTER_OTLP_*` variables as the daemon ([Turn it on](telemetry.md#turn-it-on)).

**See one sample without sending it** (needs no endpoint): it prints one line of OTLP/JSON.

```bash
dot-agent-deck-collector --once --stdout
```

**Keep it running as a systemd user service.** Put the variables in `~/.config/dot-agent-deck/collector.env`:

```bash
OTEL_EXPORTER_OTLP_ENDPOINT=https://api.honeycomb.io
OTEL_EXPORTER_OTLP_HEADERS=x-honeycomb-team=<your API key>
```

then create `~/.config/systemd/user/dot-agent-deck-collector.service` (for Homebrew or Nix, set `ExecStart` to what `command -v dot-agent-deck-collector` prints):

```ini
[Unit]
Description=dot-agent-deck per-run resource collector

[Service]
ExecStart=%h/.local/bin/dot-agent-deck-collector
EnvironmentFile=%h/.config/dot-agent-deck/collector.env
Nice=10
Restart=on-failure

[Install]
WantedBy=default.target
```

and start it:

```bash
chmod 600 ~/.config/dot-agent-deck/collector.env
systemctl --user daemon-reload
systemctl --user enable --now dot-agent-deck-collector
journalctl --user -u dot-agent-deck-collector
```

The log starts with a line naming the endpoint's host (never your headers). Like the daemon's service, it runs while you are logged in, or from boot with lingering on ([Start at boot](daemon-service.md#start-at-boot-linux)). **Turn it off** with `systemctl --user disable --now dot-agent-deck-collector`; the deck is unaffected. When stopped, it sends one last sample and exits within 10 seconds.

## Configuration

| Option | What it does |
| --- | --- |
| `--interval <seconds>` | How often to sample CPU and memory, 1 to 3600 (default 15). |
| `--disk-interval <seconds>` | How often to measure each worktree in use (default 300). `0` turns disk figures off. |
| `--once` | Take one sample, send it and exit; status 1 if the send failed or was partly rejected. |
| `--stdout` | Print each sample as one line of OTLP/JSON instead of sending it. Needs no endpoint. |
| `--send-worktree-paths` | Also send each worktree's path as `deck.worktree.path`. |
| `--all-users` | Collect every user's processes, labelling each run with `deck.run.uid`. Needs root; see [Whose processes](#whose-processes). |
| `worktree-id <path>` | Print the `deck.worktree.id` of the worktree holding `<path>`. |

It reads the standard OpenTelemetry variables, the metrics form of each winning over the general one:

| Variable | What it does |
| --- | --- |
| `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT`, or `OTEL_EXPORTER_OTLP_ENDPOINT` | Where to send; the general one gets `/v1/metrics` added. |
| `OTEL_EXPORTER_OTLP_METRICS_HEADERS`, or `OTEL_EXPORTER_OTLP_HEADERS` | Headers, usually your API key. |
| `OTEL_EXPORTER_OTLP_METRICS_PROTOCOL`, or `OTEL_EXPORTER_OTLP_PROTOCOL` | `http/protobuf` (default) or `http/json`. `grpc` makes it exit with an error. |
| `OTEL_EXPORTER_OTLP_METRICS_TIMEOUT`, or `OTEL_EXPORTER_OTLP_TIMEOUT` | How long one send may take, retries included, in milliseconds (default 10000). |
| `OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE` | `cumulative` (default) sends each run's CPU as a running total; `delta` or `lowmemory` sends the change since the last sample. |
| `OTEL_SERVICE_NAME` | The service name (default `dot-agent-deck-collector`). |
| `OTEL_RESOURCE_ATTRIBUTES` | Your own `key=value` pairs; keys starting with `deck.` are dropped. |
| `OTEL_SDK_DISABLED=true`, or `OTEL_METRICS_EXPORTER=none` | It sends nothing and exits. |

**When a send fails.** A busy or unreachable backend (HTTP 429, 502, 503, 504, no answer) is retried within the timeout and interval; a send that still fails is dropped and logged at most once a minute. An ended run's final figures are resent until one gets through, so they can arrive twice. With cumulative CPU (the default) a running run loses no CPU, since the next send carries the total; with `delta` or `lowmemory`, a dropped sample's CPU is lost. Memory, process and disk figures are always the latest.

## Read the figures

Everything it sends has `service.name`, `service.version`, `host.name`, `deck.collector.schema_version` (`2`) and your own attributes. Each figure belongs to one of three kinds of resource:

| `deck.attribution` | Which processes | Attributes |
| --- | --- | --- |
| `run` | One run: the agent and everything it started, including detached processes, except an agent started inside it, which is [a run of its own](telemetry-reference.md#agents-started-inside-another-agent) with its processes. | `deck.run.id`, and the run's `deck.pane.id`, `deck.agent`, `deck.role`, `deck.orchestration.name` and `deck.orchestration.id`; `deck.worktree.id` when in a git worktree; `deck.run.uid` with `--all-users`. |
| `unattributed` | Your other processes: the daemon, shells, editors, work that cleared its environment. Sent every sample, even empty. | none beyond the above |
| (none) | One worktree's disk space. | `deck.worktree.id` |

| Metric | Unit | What it is |
| --- | --- | --- |
| `deck.run.cpu.time` | seconds | CPU time the run's processes used, finished ones included. A running total; its rate is how many cores the run keeps busy. |
| `deck.run.memory.pss` | bytes | The run's proportional memory, as `deck.memory.kind` = `anon`, `file` and `shmem`; their sum is the whole. |
| `deck.run.processes` | processes | Processes the run has now. |
| `deck.run.cgroup.cpu.time` | seconds | Only for a run in its own cgroup ([Count detached work exactly](#count-detached-work-exactly-linux)): CPU of everything the run started, agents started inside it included. A running total. |
| `deck.run.cgroup.memory` | bytes | Only for a run in its own cgroup: memory charged to it, agents started inside it included, as `deck.memory.kind` = `current` (page cache included) and `anon`. |
| `deck.worktree.disk.usage` | bytes | Disk space under the worktree, every `--disk-interval`. An early-stopped measurement carries `deck.worktree.disk.complete` = `false`. |

**Proportional memory** splits each shared page among the processes sharing it, so a run's sum counts each page once; resident memory, which most monitors show, often overstates a run two to four times. `anon` (heap and stacks) is closest to what the run costs the machine.

**A run that ended** is sent once more with its final CPU and zero processes and memory. To see what one run cost, filter the metrics by its `deck.run.id`.

### Disk per worktree

Disk is per worktree, because several runs usually share one. A run's `deck.worktree.id` is the git worktree its agent was in when the collector first saw it. The figure is sent once per worktree, while a run works in it, and counts every file under it, build output included, without following symlinks or crossing mounts; a nested repository is measured on its own, and a main checkout includes its `.git` directory.

**Very large worktrees.** A measurement stops after 10 minutes, 4 million entries, or 64 directories deep, and sends what it counted with `deck.worktree.disk.complete` = `false`. When adding up disk use, take one figure per worktree and do not mix incomplete and complete figures.

**`deck.worktree.id` is a SHA-256 hash of the worktree's path**: `dot-agent-deck-collector worktree-id <path>` shows a path's id. It keeps paths out of your backend but is not a secret: anyone who guesses a path can compute it.

## What it misses, and what it costs

It samples every `--interval` seconds, so:

- **Work that stays among the run's processes is counted**, short-lived children included.
- **Work that detaches and finishes between samples is undercounted** in `deck.run.cpu.time`, and work that also clears its environment is unattributed; `deck.run.cgroup.cpu.time` counts both.
- **The last interval of a run** (up to `--interval` seconds of CPU) is lost when its agent exits.
- **At a 1-second interval** a process ending mid-sample can be counted twice.
- **A process that hides itself from inspection**, as `ssh-agent` does, may have its memory unread.
- **Other users' processes** are collected only with `--all-users`.

**What it costs.** On a busy 16-core machine with 14 runs, one sample took about 0.2 seconds of CPU: about 1.4% of one core at the default interval, under 6 MB of memory. Disk measurement depends on worktree size: nine worktrees of 185 GB took 26 seconds the first time and 2.3 seconds once cached.

## Count detached work exactly (Linux)

When the daemon runs as the service `dot-agent-deck daemon install` sets up ([Run the Daemon as a Service](daemon-service.md)), it starts each agent in its own cgroup, named `run-<deck.run.id>`, and the collector reads it. Everything the agent starts stays in it, so `deck.run.cgroup.cpu.time` and `deck.run.cgroup.memory` are the run's whole use.

- **Use the `cgroup` metrics where a run has them**; the other metrics are sent for every run.
- **It needs that service on cgroup v2.** A daemon the desktop app or the TUI started, a service set up by an older release (run `daemon install` again), a host without systemd or cgroup v2, and macOS give no `cgroup` metrics. The daemon's log says which at start: `each agent run starts in its own cgroup`, or `agent runs share the daemon's cgroup` and why.
- **After a run's agent exits**, a detached process that keeps running is no longer counted.
- **To turn it off**, set `DOT_AGENT_DECK_RUN_CGROUPS=0` for the service (`systemctl --user edit dot-agent-deck.service`, then `Environment=DOT_AGENT_DECK_RUN_CGROUPS=0`) and restart it.

## What it sends

Numbers, and the ids and attributes on this page. It does not send process names, command lines, process ids, user names, file names or paths, apart from each run's numeric user id with `--all-users` and worktree paths with `--send-worktree-paths`. Your `OTEL_SERVICE_NAME` and `OTEL_RESOURCE_ATTRIBUTES` are sent as written.

## Whose processes

By default it looks only at its own user's processes. With `--all-users`, as root, every user's runs (ids, panes, agents, roles, orchestration names, worktree ids) go to your backend, kept apart by `deck.run.uid`.

A process's run is read from the run attributes in its environment, which a process can change, so the figures show where your agents' work went; they are not proof against a process that sets out to be counted elsewhere.

## macOS

The collector does not run on macOS: it prints `only Linux is supported` and exits. The deck's spans and the agents' own telemetry work as on Linux.
