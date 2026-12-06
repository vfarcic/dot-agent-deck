# CPU, Memory and Disk per Run

`dot-agent-deck-collector`, a separate program that ships with DOT Deck (`dot-agent-deck`), sends each agent run's CPU time, memory and number of processes every 15 seconds, and the disk space of each worktree a run works in every 5 minutes, as OpenTelemetry metrics to the same backend as the deck's [telemetry](telemetry.md). Install it and run `dot-agent-deck-collector --once --stdout` to see one sample; run it as a service to keep it sending. It works on Linux only.

Each run's figures carry the run's `deck.run.id`, so in the backend they sit next to its `agent.run` span and the agent's own telemetry: on a busy machine that tells you which run is burning CPU, which is holding memory and which worktree is filling the disk.

The collector runs beside the deck, not inside it. You start it, one per machine, and it covers every deck you run there as the same user; the deck does not start it, and it changes nothing about how the deck or its agents behave. Its figures appear in your backend only: the TUI and the desktop app do not show them.

## Install the collector

- **Release binary.** Each release, from the one that introduced the collector, carries `dot-agent-deck-collector-linux-amd64` and `dot-agent-deck-collector-linux-arm64` beside the deck's binaries, listed in the same `checksums.txt` and with the same build provenance. Download it the way [Download Binary](installation.md#download-binary) describes for the deck, and save it as `dot-agent-deck-collector`:

  ```bash
  ASSET=dot-agent-deck-collector-linux-amd64   # or dot-agent-deck-collector-linux-arm64
  curl -fsSL -o ~/.local/bin/dot-agent-deck-collector \
    "https://github.com/vfarcic/dot-agent-deck/releases/latest/download/$ASSET"
  chmod +x ~/.local/bin/dot-agent-deck-collector
  ```

- **Homebrew.** On Linux, `brew install dot-agent-deck` (or `dot-agent-deck-beta`) installs `dot-agent-deck-collector` next to `dot-agent-deck`. If your Homebrew install has no collector, `brew upgrade dot-agent-deck` (or `brew upgrade dot-agent-deck-beta`) adds it. On macOS the formula installs only the deck.
- **Nix.** The package installs `dot-agent-deck-collector` next to `dot-agent-deck`.
- **Build from source.** `cargo build --release --locked` builds `target/release/dot-agent-deck-collector` next to the deck; copy it onto your `PATH`.

**Upgrading.** Upgrading the deck from the TUI, with `dot-agent-deck upgrade`, or from the desktop app upgrades a collector that sits in the same directory as the `dot-agent-deck` being upgraded (`~/.local/bin` above) to the same release, checked the same way as the deck:

- If the systemd user service in [Run the collector](#run-the-collector) runs that file, it is restarted; otherwise the result says that a collector you started yourself keeps running the old version until you restart it.
- In a directory you cannot write, such as `/usr/local/bin`, the new collector is downloaded and checked, and the `sudo` command that installs it is shown.
- A Homebrew or Nix install upgrades the collector with its package: `brew upgrade` of your formula, and `dot-agent-deck upgrade` on a Homebrew copy, upgrade both.
- A collector anywhere else, such as one you built from source, is left alone and named in the result: replace it the way you installed it. With no collector installed, the upgrade installs none.
- The upgrade to the first release that does this runs from your older deck, so it leaves the collector as it was: replace it by hand that once.

[The resource collector after an upgrade](installation.md#the-resource-collector-after-an-upgrade) lists what the result can say.

## Run the collector

Run the collector as the same user who runs your decks, with the same `OTEL_EXPORTER_OTLP_*` variables the daemon has ([Turn it on](telemetry.md#turn-it-on)), so its metrics land in the same backend as the runs.

**See one sample without sending it.** Take one sample and print it as a line of OTLP/JSON instead of sending it (this needs no endpoint):

```bash
dot-agent-deck-collector --once --stdout
```

**Keep it running as a systemd user service.** Put the variables in a file only you can read, `~/.config/dot-agent-deck/collector.env`:

```bash
OTEL_EXPORTER_OTLP_ENDPOINT=https://api.honeycomb.io
OTEL_EXPORTER_OTLP_HEADERS=x-honeycomb-team=<your API key>
```

then create `~/.config/systemd/user/dot-agent-deck-collector.service`. `ExecStart` below is the release-binary path; for a Homebrew or Nix install, use the path `command -v dot-agent-deck-collector` prints instead:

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

The log starts with a line naming the endpoint's host it sends to (never your headers). Like the daemon's service, a user service runs while you are logged in, or from boot with lingering on ([Start at boot](daemon-service.md#start-at-boot-linux)). `Nice=10` makes it give way to your agents when the machine is busy.

**Turn it off** with `systemctl --user disable --now dot-agent-deck-collector`; the deck is unaffected. When stopped, it sends one last sample, waiting up to 5 seconds for disk measurements already in progress (a longer one, such as the first of a large worktree, is left out). It exits within 10 seconds of being asked to stop; what it has not sent by then is not sent.

## Configuration

| Option | What it does |
| --- | --- |
| `--interval <seconds>` | How often to sample CPU and memory, from 1 to 3600 (default 15). |
| `--disk-interval <seconds>` | How often to measure each worktree a run is working in (default 300). `0` turns disk figures off. |
| `--once` | Take one sample, measure every worktree in use, send it and exit. Exits with status 1 if the send failed or the backend rejected part of it. |
| `--stdout` | Print each sample as one line of OTLP/JSON instead of sending it. Needs no endpoint. |
| `--send-worktree-paths` | Also send each worktree's path as `deck.worktree.path`. Off by default. |
| `--all-users` | Collect the processes of every user it can read, not only its own user's, and label each run with its numeric user id, `deck.run.uid`. Needs root; [Whose processes](#whose-processes) says what that sends. |
| `worktree-id <path>` | Print the `deck.worktree.id` of the worktree that holds `<path>`, to tell which worktree an id in your backend is. |

It reads the standard OpenTelemetry variables, the metrics form of each taking the place of the general one:

| Variable | What it does |
| --- | --- |
| `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT`, or `OTEL_EXPORTER_OTLP_ENDPOINT` | Where to send. The general one gets `/v1/metrics` added, the metrics one is used as written. |
| `OTEL_EXPORTER_OTLP_METRICS_HEADERS`, or `OTEL_EXPORTER_OTLP_HEADERS` | Headers to send, usually your API key. |
| `OTEL_EXPORTER_OTLP_METRICS_PROTOCOL`, or `OTEL_EXPORTER_OTLP_PROTOCOL` | `http/protobuf` (the default) or `http/json`. With `grpc` the collector exits with an error: point it at your backend's HTTP endpoint. |
| `OTEL_EXPORTER_OTLP_METRICS_TIMEOUT`, or `OTEL_EXPORTER_OTLP_TIMEOUT` | How long one send may take, retries included, in milliseconds (default 10000). `0`, or anything that is not a number, means the default. |
| `OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE` | `cumulative` (the default) sends each run's CPU as a running total; `delta` or `lowmemory` sends what it used since the previous sample. |
| `OTEL_SERVICE_NAME` | The service name (default `dot-agent-deck-collector`). |
| `OTEL_RESOURCE_ATTRIBUTES` | Your own `key=value` pairs, added to everything it sends. Keys starting with `deck.` are dropped, so a collector started from inside a deck pane does not label every figure with that pane's run. |
| `OTEL_SDK_DISABLED=true`, or `OTEL_METRICS_EXPORTER=none` | The collector sends nothing and exits. |

**When a send fails.** A send that fails because the backend is busy or unreachable (HTTP 429, 502, 503 or 504, no connection, no answer in time) is retried, at least as long apart as the backend's `Retry-After` asks, within the timeout and the sampling interval. A send that still fails, or that the backend turns away, is dropped and logged at most once a minute, and the collector carries on. A send whose answer is incomplete counts as failed even though the backend may have kept it, so an ended run's final figures can arrive twice. What a dropped sample costs:

- **A run still running** loses no CPU with cumulative CPU (the default): its next delivered send carries its full total, so the dropped sample is a gap, not a wrong total.
- **A run that ended** has its final figures sent again with every later sample until one gets through (up to 1024 ended runs; past that the oldest are dropped, and the log says how many).
- **With `delta` or `lowmemory` temporality**, the CPU a dropped sample carried is lost.
- **Memory, process counts and disk** in a dropped sample are lost; the next sample carries current figures.

When the backend accepts a send but reports that it rejected some data points, the collector logs how many (not the backend's message) and does not send them again; with `--once`, it then exits with status 1.

## Read the figures

Everything the collector sends has `service.name` (`dot-agent-deck-collector`), `service.version`, `host.name`, `deck.collector.schema_version` (`2`; it changes when the set or meaning of these figures changes, and `2` added the two `deck.run.cgroup.*` metrics) and your own `OTEL_RESOURCE_ATTRIBUTES` pairs. Each figure belongs to one of three kinds of resource:

| `deck.attribution` | Which processes | Attributes |
| --- | --- | --- |
| `run` | The processes of one run: the agent and everything it started, including a process that detached from it. | `deck.run.id`, and the run's `deck.pane.id`, `deck.agent`, `deck.role`, `deck.orchestration.name` and `deck.orchestration.id` where it has them, as on its `agent.run` span; `deck.worktree.id` when the run works in a git worktree; with `--all-users`, `deck.run.uid`. |
| `unattributed` | Your other processes: the deck's daemon, your shell, editors, and work started with its environment cleared that left a run's processes. Sent with every sample, even when empty. | none beyond the ones above |
| (none) | A worktree's disk space, one resource per worktree. | `deck.worktree.id` |

| Metric | Unit | What it is |
| --- | --- | --- |
| `deck.run.cpu.time` | seconds | The CPU time the run's processes have used, including finished ones. A running total; its rate is how many cores the run keeps busy. |
| `deck.run.memory.pss` | bytes | The run's proportional memory, as three points with `deck.memory.kind` = `anon`, `file` and `shmem`; their sum is the run's whole proportional memory. |
| `deck.run.processes` | processes | How many processes the run has right now. |
| `deck.run.cgroup.cpu.time` | seconds | Only for a run in a cgroup of its own ([Count detached work exactly](#count-detached-work-exactly-linux)): the CPU time of everything the run started, including work that detached or cleared its environment. A running total. |
| `deck.run.cgroup.memory` | bytes | Only for a run in a cgroup of its own: the memory charged to it, as `deck.memory.kind` = `current` (everything, page cache included) and `anon` (what its processes own). |
| `deck.worktree.disk.usage` | bytes | The disk space allocated under the worktree, measured every `--disk-interval`. A measurement that stopped early carries `deck.worktree.disk.complete` = `false`. |

**Proportional memory** splits each page that several processes share among them, so adding it up over a run counts each page once; resident memory, what most process monitors show, counts a shared page in full for each process and overstates a run's memory, often two to four times. `anon` (heap and stacks) is the closest figure to what the run costs the machine; `file` is their share of mapped files, mostly program code and shared libraries the kernel can drop and reload; `shmem` is shared memory.

**A run that ended** is sent once more with its final CPU, zero processes and zero memory, then no more. To see what one run cost, take its `deck.run.id` from its `agent.run` span and filter the collector's metrics by it.

### Disk per worktree

Disk is per worktree, not per run, because several runs usually work in the same worktree. A run's `deck.worktree.id` names the worktree its agent was in when the collector first saw the run, for the rest of the run; a run that was in no worktree then, or whose worktree could not be found within a second (such as on a network mount that stopped answering), has none, while its CPU and memory are still sent. A directory is a git worktree when it holds a `.git` directory or the `.git` file of a linked worktree or submodule (a `.git` symlink does not count).

The worktree's figure is sent once, however many runs use it, and only while a run is working in it. It counts the files under the worktree's top directory, build output included, each once; it does not follow symlinks and skips directories mounted inside the worktree. A git repository or worktree nested inside it is measured on its own. A main checkout's figure includes its `.git` directory, which holds the history of its linked worktrees too.

**Very large worktrees.** A measurement stops after 10 minutes, 4 million entries, or a million tracked directories and hard-linked files, and goes at most 64 directories deep; a hung network mount can hold it longer. A measurement that stops early or cannot read part of the worktree sends what it counted, a lower bound, with `deck.worktree.disk.complete` = `false`, and the log names the worktree's id. An incomplete figure is a separate series from the complete ones, so when you add up disk use, take one figure per worktree and do not add an incomplete figure to a complete one of the same worktree. A measurement that fails altogether, for example because the worktree was removed, withdraws its figure until a measurement succeeds again, and the log says why.

**`deck.worktree.id` is a SHA-256 hash of the worktree's path**: run `dot-agent-deck-collector worktree-id <path>` to see a path's id. It keeps the path out of your backend, but it is not a secret: anyone who can guess a path can compute its id, and the same path on two machines has the same id.

## What it misses, and what it costs

The collector looks at your processes every `--interval` seconds, so it sees what is running at those moments:

- **Work that stays among the run's processes is counted**: commands the agent runs, builds and tests, and their short-lived children. In the workloads measured, the CPU figures agreed with an exact per-run measurement to within 0.1 s at every interval from 1 to 30 seconds.
- **Sampling can overcount slightly** at a 1-second interval: a process that finishes while a sample is read can be counted twice (4% high once in testing; not at 2 seconds or slower).
- **Work that detaches from the run and finishes between two samples is undercounted** in `deck.run.cpu.time`: a process that double-forks away keeps counting while it is alive at a sample, but what it uses after the last sample that saw it is lost (a short detached burst was counted about 22% on average at the default 15 seconds). A shorter `--interval` catches more, at a higher cost; `deck.run.cgroup.cpu.time` counts it exactly ([Count detached work exactly](#count-detached-work-exactly-linux)).
- **The last interval of a run** is lost when its agent exits: up to `--interval` seconds of its CPU.
- **Work started with its environment cleared that also detaches** is counted as unattributed, or not at all when it finishes between samples; `deck.run.cgroup.cpu.time` counts it with the run.
- **A process that hides itself from inspection**, as `ssh-agent` and some password managers do, may keep its memory unread (its CPU still counts) and its run unknown; the collector then uses a run it already knew for it, or the run of the process that started it, or counts it as unattributed.
- **Other users' processes** are not collected unless you pass `--all-users`, which needs root.

**What it costs.** On a busy 16-core machine with 14 runs, one sample took about 0.2 seconds of CPU: about 1.4% of one core at the default 15-second interval and about 19% at `--interval 1`, with under 6 MB of memory. Measuring disk comes on top every `--disk-interval` and depends on the size of the worktrees: nine worktrees holding 185 GB took 26 seconds the first time and 2.3 seconds once cached.

## Count detached work exactly (Linux)

When the deck's daemon runs as the service `dot-agent-deck daemon install` sets up ([Run the Daemon as a Service](daemon-service.md)), it starts each agent in a cgroup of its own, and the collector reads it. Everything the agent starts stays in it, whatever it does with its parent or environment, so `deck.run.cgroup.cpu.time` and `deck.run.cgroup.memory` are the run's whole use. A tool that reads cgroups, such as Prometheus's `process-exporter` or the OpenTelemetry Collector's process scraper, can group by it too: each run's cgroup is named `run-<deck.run.id>`.

- **Use the `cgroup` metrics where a run has them, and the others where it does not.** `deck.run.cpu.time`, `deck.run.memory.pss` and `deck.run.processes` are sent for every run.
- **It needs a daemon in a delegated systemd service or scope on cgroup v2,** which the service `daemon install` sets up provides. A daemon the TUI or the desktop app started on its own (outside such a unit), a service installed by an earlier release (run `daemon install` again), a host without systemd or cgroup v2, and macOS start agents without a cgroup each, and their runs have no `cgroup` metrics. The daemon's log says which it is when it starts: `each agent run starts in its own cgroup`, or `agent runs share the daemon's cgroup` and why.
- **What it still misses:** after a run's agent exits, the collector stops reporting the run, so a detached process that keeps running is not counted from then on. A run's cgroup is removed a minute or two after its last process ends.
- **To turn it off**, set `DOT_AGENT_DECK_RUN_CGROUPS=0` for the service (`systemctl --user edit dot-agent-deck.service`, then `Environment=DOT_AGENT_DECK_RUN_CGROUPS=0`) and restart it.

## What it sends

The collector sends numbers, the ids and attributes on this page, and nothing else. It does not send process names, command lines, process ids, user names, file names, environment contents beyond the run attributes, or paths. With `--all-users` it adds each run's numeric user id. With `--send-worktree-paths` it adds each worktree's path, `deck.worktree.path`, to the worktree's resource and to each run working in it. Your `OTEL_SERVICE_NAME` and `OTEL_RESOURCE_ATTRIBUTES` are sent as you wrote them.

## Whose processes

By default the collector looks only at processes of the user it runs as. With `--all-users`, run as root, it collects every user's processes: their runs' ids, panes, agents, roles, orchestration names and worktree ids go to your backend too, including the work of users who did not set up the collector. Each user's processes are kept in runs of their own, so two users' processes with the same `deck.run.id` are two runs, which `deck.run.uid` tells apart.

The collector learns a process's run from the run attributes the deck puts in its environment, which a process can change. So a process can claim to belong to any run of its user, or to none, and one that starts a program with another run's attributes moves to that run from then on. The figures tell you where your agents' work went; they are not proof against a process that sets out to be counted elsewhere.

## macOS

The collector does not run on macOS: it prints `only Linux is supported` and exits, so per-run CPU, memory, process and disk figures are not available on a Mac. The deck's spans and the agents' own telemetry work as on Linux.
