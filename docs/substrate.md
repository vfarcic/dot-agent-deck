# Agents on a Deck in a Cluster

On a DOT Deck (`dot-agent-deck`) that runs [in a Kubernetes cluster](remote-kubernetes.md), each AI coding agent works in a sandbox of [Agent Substrate](https://github.com/agent-substrate/substrate), and you use it from its pane like any other agent. This page says what the agent image holds, which agents run there and what cannot, what the badges mean, when an agent sleeps, and which settings the deck has. To see or change the settings, open **Settings → Substrate** in the desktop app, press `,` on the TUI's dashboard, or run `dot-agent-deck substrate show`.

## The agent image

Unless you choose another, every agent on the deck runs in one image, `ghcr.io/vfarcic/dot-agent-deck/agent`, published with each release for amd64 and arm64. An installed deck already uses the one of its own version, so you set nothing. It holds:

- **Agents:** Claude Code, Codex, OpenCode and Pi, each at a fixed version. It does not hold Antigravity, which you can [add](#add-antigravity).
- **Tools:** `git`, `git-lfs`, `gh`, `curl`, `jq`, `make`, `python3`, `node`, `npm`, ripgrep (`rg`), `fd`, `less`, `zip` and `unzip`.

It holds no compilers or other language toolchains, and no SSH client: `git` works over HTTPS. The image is about 0.7 GB to download and 1.7 GB unpacked, so the first agent on a cluster node takes longest to start.

### Use an image of your own

Add what your project needs to the deck's image. Use the version of your deck as the tag, and leave the user as it is: the deck starts the agent as uid 1000 itself.

```dockerfile
FROM ghcr.io/vfarcic/dot-agent-deck/agent:<version>
RUN apt-get update && apt-get install -y --no-install-recommends build-essential && rm -rf /var/lib/apt/lists/*
```

Build it for your cluster's architecture, push it, and give the deck its digest. A tag alone is refused:

```bash
docker buildx build --platform linux/amd64 --push -t registry.example.com/agent:1 .
docker buildx imagetools inspect registry.example.com/agent:1      # prints the digest
dot-agent-deck substrate set image registry.example.com/agent@sha256:<digest> --deck team-deck
```

Agents started afterwards use it, also when you reviewed their start before the change; an empty value goes back to the deck's own image. To give only one role or one start an image, see [An image for one role](substrate-teams.md#an-image-for-one-role). **Build it again each time you upgrade the deck**, because an agent can fail to start from an image of another version.

**To start from a base of your own**, copy the deck's program into it. The base needs glibc 2.39 or later (Debian 13 or Ubuntu 24.04, for example), `bash`, `git`, `setpriv` and `env`, a user with uid and gid 1000, and the agents you want:

```dockerfile
COPY --from=ghcr.io/vfarcic/dot-agent-deck/agent:<version> /usr/local/bin/dot-agent-deck /usr/local/bin/dot-agent-deck
ENTRYPOINT ["/usr/local/bin/dot-agent-deck", "agent-host"]
```

Keep root as the image's user, and make the directories on its `PATH`, and the programs in them, non-writable by uid 1000.

**Before you use an image**, check these, because the deck looks at no image before a start:

- **The cluster's nodes must be able to pull it.** The nodes fetch it, not the agent, so neither the deck's credentials nor the sites its agents may reach play a part. For a private registry, ask whoever runs the cluster to give its nodes access.
- **You trust it as you trust the deck's own.** The image holds the program the deck talks to, and everything the agent runs comes from it.

An image that cannot be fetched, or that is built wrong, shows when an agent starts: [the agent does not start](remote-kubernetes-troubleshooting.md#when-an-agent-does-not-start), and its pane says why.

### Add Antigravity

The published image does not hold Antigravity's CLI. This image adds it, here for amd64:

```dockerfile
FROM ghcr.io/vfarcic/dot-agent-deck/agent:<version>
ADD --checksum=sha256:308f1921e3148e6bd0a3414c033b2e131eca530016c633bb3a0283c7c2d5130b \
  https://github.com/google-antigravity/antigravity-cli/releases/download/1.6.5/agy_cli_linux_x64.tar.gz /tmp/agy.tar.gz
RUN tar -xzf /tmp/agy.tar.gz -C /usr/local/bin --no-same-owner --transform 's/^antigravity$/agy/' antigravity \
  && rm /tmp/agy.tar.gz
```

For arm64, use `agy_cli_linux_arm64.tar.gz` with `sha256:d6e8f61839a3a4a6fa9e81c2c2621dca02949173f1fa6bc5676f89b8b65abd77`. Then give the deck [its Gemini key](substrate-credentials.md#a-key-for-any-other-provider) and start the agent with `agy`.

## Which agents run there

Claude Code, Codex, OpenCode, Pi and Antigravity report their status and take the tasks sent to them, with nothing to set up in the sandbox: the deck installs its hooks, trusts the repository you approved, and signs the agent in with its key. [Messages](orchestration-delivery.md) reach them as they reach a local agent; a very long one arrives shortened, and `dot-agent-deck inbox fetch` returns it whole.

What an agent on your computer has and one in a cluster does not:

- **The `QUESTION` badge and its notification.** An agent that asks you something shows **Needs Input**, without the question. Open its pane and answer there.
- **Subscription sign-in, except for Claude Code.** Codex, OpenCode, Pi and Antigravity use API keys ([Subscriptions and cloud identities](substrate-credentials.md#subscriptions-and-cloud-identities)).
- **Tokens and cost** in [telemetry](telemetry.md). The agent's run is still exported. An agent it starts in its own terminal, such as `codex exec`, gets no run of its own.
- **Idle after you interrupt Claude Code** with `Esc` or `Ctrl+C`: it keeps the status it had until your next prompt.
- **Checked badges in [Brief](brief.md).** Ask the agent to use ordinary links to pull requests and issues.
- **[Schedules](scheduled-tasks.md).** A deck in a cluster has none, and neither client offers them there.
- **Your environment variables and files.** Write a variable that is not a secret into the **Command**, as in `RUST_LOG=debug claude`.

## What cannot run in a sandbox

**Docker and KinD do not run in a sandbox**, and neither does a test suite that needs them. Have the agent push its branch and let your CI run those tests, or work on that project on a deck on your computer or [on a server](remote-environments.md).

**Codex's own command sandbox does not run there either**, so commands Codex wants to run in it fail. Start it with `codex --sandbox danger-full-access`, as the agent's **Command** or the role's `command` in `.dot-agent-deck.toml`. Codex can then change files and run commands without asking you first; the agent's sandbox in the cluster still contains it.

An agent also cannot start another from a directory: `dispatch --dir` is refused, and [`dispatch --repo`](substrate-teams.md#let-an-agent-dispatch-work) takes its place.

## What an agent's badge says

The agent's card in the TUI, its row in the desktop app and its pane in both carry a badge.

| Badge | Means |
| --- | --- |
| `Substrate · starting` | The deck is creating the agent's sandbox and waiting for it to come up. The first agent from a new image or size takes longest, up to a few minutes; later ones start faster. |
| `Substrate` | The agent is running in Substrate and the deck is connected to it. |
| `Substrate · reconnecting` | The deck lost its connection to the sandbox, or restarted, and is reconnecting. The agent keeps working; what you type waits and is delivered once, and its output arrives when the connection is back. |
| `Substrate · asleep` | The agent is idle and asleep, freeing the cluster ([Sleeping agents](#sleeping-agents)). Opening its pane, typing to it or sending it mail wakes it. |
| `Substrate · waking` | The deck is waking the agent. What you type waits and is delivered once it is awake. |
| `Substrate · wake failed` | The deck could not wake the agent; the pane's last line says why, for example that the cluster has no room for it. Type in the pane to try again. Mail for it tries again on its own. |
| `Substrate · blocked` | The agent tried to reach a site it may not reach; its card or row says which ([When an agent is blocked](substrate-credentials.md#when-an-agent-is-blocked)). |
| `Substrate · start failed` | The agent never started; its card or row says why ([When an agent does not start](remote-kubernetes-troubleshooting.md#when-an-agent-does-not-start)). |
| `Substrate · link lost` | The deck lost the agent after it started, for example because its sandbox restarted, failed or was deleted. The card or row and the pane's last line say why, and whether the sandbox was kept until you close the agent ([When an agent ended or the deck lost it](remote-kubernetes-troubleshooting.md#when-an-agent-ended-or-the-deck-lost-it)). Start a new one to carry on. |
| `Substrate · out of memory` | The agent used more memory than its sandbox has, and was stopped ([When an agent ran out of memory](remote-kubernetes-troubleshooting.md#when-an-agent-ran-out-of-memory)). |
| `Substrate · ended` | The agent ended by itself and was not closed. The deck keeps its sandbox until you close the agent. |

## Sleeping agents

An idle agent goes to sleep, holding no CPU or memory in the cluster, and wakes where it left off, with its conversation, files and running state. It sleeps once all of these have held for five minutes, or the delay in `sleep_after`:

- Its status is **Idle** or **Needs Input**.
- No client shows its pane, and no `dot-agent-deck pane attach` to it is open.
- No message is waiting for it, and none of its own `dot-agent-deck` commands is running.
- Nothing it started is still running, such as a dev server or a test run.

**What wakes it:** opening its pane, typing in it, a message sent to it, and restarting its pane. Waking usually takes a few seconds, and what you send meanwhile is delivered once it is awake.

**An agent's own timer does not wake it.** One that waits on a timer of its own, such as Claude Code's `/loop`, pauses while it sleeps. Set `sleep_after` to `off` for a deck whose agents have to work on time.

An older TUI or desktop app keeps every agent it is attached to awake: update it. A sleeping agent is kept as [a snapshot in the cluster](substrate-credentials.md#what-a-sleeping-agents-snapshot-holds-and-who-can-read-it).

## When the deck restarts

Closing the desktop app or the TUI leaves the agents running, and so does a restart or an upgrade of the deck. Each agent keeps working in its sandbox, and the deck takes it back with its conversation and files.

- The badge reads `Substrate · reconnecting` until the deck reaches the agent. One that was asleep stays asleep.
- The card in the TUI, and the pane's header in the desktop app, say `DOT Deck restarted: earlier output is gone; check your last input arrived.`
- Messages the agent had not confirmed are not sent again. A line names them: `May not have arrived, not sent again: …`. Ask their senders to repeat them if they are still needed.
- A `dot-agent-deck` command the agent was running can fail, saying that the deck may already have done it.
- An agent whose sandbox restarted meanwhile, or whose pane was being restarted, cannot be taken back ([When an agent ended or the deck lost it](remote-kubernetes-troubleshooting.md#when-an-agent-ended-or-the-deck-lost-it)).

## The settings

The settings belong to the deck, so every client shows and changes the same ones. None holds a secret, and none has to be set before the first agent.

- **Desktop app:** open **Settings → Substrate**, and choose the deck when the app shows several. Press the pencil beside a setting, type its value, and press **Save** or `Enter`; **Cancel** or `Escape` leaves it.
- **TUI:** press `,` on the dashboard (**Substrate connection**). `Up` / `Down` select a setting, `Enter` edits it and saves it, `Ctrl+u` clears what you typed, `Escape` cancels or closes, and `t` runs the connection check.
- **Command line:** in a terminal outside the deck's agents, add `--deck <name>` to each command:

  ```bash
  dot-agent-deck substrate show --deck team-deck                 # each setting and where its value comes from
  dot-agent-deck substrate set sleep_after 10m --deck team-deck
  dot-agent-deck substrate set image "" --deck team-deck         # an empty value clears it
  dot-agent-deck substrate test --deck team-deck                 # the connection check
  ```

  Each takes `--json`. The exit codes are 0 for done (for `test`, every piece passed), 1 for a refused value, a piece that failed or a deck that stopped answering, 2 when the deck is not one in a cluster, and 3 when no daemon is reachable.

Each value is marked **set at install**, **set**, **default** or **unset**. One **set at install** changes only through [Change install settings](remote-kubernetes.md#change-install-settings). A refused value is not saved, and the reason is shown.

| Setting | Set by | Default | What it is |
| --- | --- | --- | --- |
| `control_api` | the installation | — | The address (`host:port`) of Substrate's control API. |
| `router` | the installation | — | The address (`host:port`) of Substrate's router. |
| `atespace` | the installation | — | The atespace (Substrate's namespace for agents) that holds this deck's agents, one per deck. |
| `agent_image` | the installation | — | The container image agents run in unless `image` is set, pinned by digest. |
| `credentials.<for>` | the installation | — | One line for each credential the deck was installed with, such as `credentials.anthropic`, with the Kubernetes Secret that holds it, or `credentials` with `none`: [Which credential each agent gets](substrate-credentials.md#which-credential-each-agent-gets). |
| `image` | you | `agent_image` | A project's own container image for its agents, in place of `agent_image`, unless its start names another, pinned by digest (`name@sha256:` and 64 hex digits; a tag before the `@` is allowed). See [Use an image of your own](#use-an-image-of-your-own). |
| `network.allow`, `network.defaults` | you | — | The sites every agent may reach: [What an agent can reach](substrate-credentials.md#what-an-agent-can-reach). |
| `size.cpu` | you | the installation's, saved at the first start | An agent's CPU, in cores with up to three decimals (`2`, `1.5`, `0.001`) or millicores (`500m`), unless its start names another. |
| `size.memory` | you | the installation's, saved at the first start | An agent's memory, as whole bytes or with a unit and up to three decimals (`8Gi`, `1.5Gi`, `512Mi`), unless its start names another. |
| `sleep_after` | you | `5m` | How long an idle agent waits, with nobody viewing it and no work queued for it, before the deck puts it to sleep: `90s`, `5m`, `1h` and so on, at least `1m`, or `off` to keep agents awake ([Sleeping agents](#sleeping-agents)). |

At its first start the deck saves the size it was installed with as `size.cpu` and `size.memory`. From then on only these settings change it, not a later `helm upgrade`. Running agents keep their size.

## The connection check

The check reports each piece on its own line. It changes no setting and starts no agent. In the desktop app, press **Test connection** under **Settings → Substrate**.

`[ok  ]` passed, `[FAIL]` failed and is followed by what to do, `[skip]` was not checked because something it needs failed first, `[note]` is information, and `[warn]` is a risk that does not stop agents from starting. The last line says `The deck can reach Substrate.` once every piece passes.

| Piece | Passes when | When it fails |
| --- | --- | --- |
| Settings | every stored value is valid | Set a valid value, or clear the setting. |
| Control API | Substrate's control API answers over verified TLS and accepts the deck's token | Check that Substrate is running and that the deck's pod reaches it; for a refused token or a missing file, check the pod's volumes and its events. |
| Atespace | the deck's atespace exists and the deck can create and manage agents in it | Ask the cluster's Substrate admin to create the atespace and grant the deck's identity the editor role on it. |
| Router identity | the deck has its router certificate | Check the pod's volumes and its events. |
| Router | the router answers and accepts the deck's identity | Check that Substrate's router is running and that the deck's pod reaches it. |
| Credentials | the deck's atespace may use Secrets in the namespace of each credential the deck was installed with. It also says which agents each serves, and is a `[note]` when there is none or the grant cannot be read. It does not check that a provider accepts them. | Ask the cluster's admin to grant the atespace that namespace ([Put a key in the cluster](substrate-credentials.md#put-a-key-in-the-cluster)). |
| Certificate requests | the deck's own account may not request certificates that would let it pass as another part of Substrate. Otherwise it is a `[warn]` naming where, or saying it could not be checked; agents still start. | Ask the cluster's administrator to remove that permission. |

Two lines are always a `[note]`: what the deck's router identity reaches, which is every agent in the cluster in every atespace, and what [a sleeping agent's snapshot](substrate-credentials.md#what-a-sleeping-agents-snapshot-holds-and-who-can-read-it) holds.
