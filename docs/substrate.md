# Run Agents in Agent Substrate

DOT Deck (`dot-agent-deck`) runs agents in an [Agent Substrate](https://github.com/agent-substrate/substrate) cluster, a Kubernetes runtime that gives each AI coding agent a sandbox of its own. A deck installed in the cluster runs every agent you start there in Substrate, while you work with it from its pane as usual; a deck on your own machine runs its agents on that machine. To set such a deck up, open **Settings → Substrate** in the desktop app, press `,` on the TUI's dashboard, or run `dot-agent-deck substrate set`.

## What you bring

- **A Kubernetes cluster with Substrate installed.** DOT Deck does not install or operate Substrate; install it with [Substrate's own installer](https://github.com/agent-substrate/substrate). DOT Deck is tested against Substrate 1.0.1.
- **A container image** for the deck's agents to run in, pinned by digest (`registry.example.com/agent@sha256:…`), because Substrate runs an image only by its digest. To find an image's digest, run `docker buildx imagetools inspect <image>` or `crane digest <image>`. The image holds DOT Deck's own `dot-agent-deck` at `/usr/local/bin/dot-agent-deck`, at the same version as the deck, and the agent's CLI. Build it from `images/agent/Dockerfile` in a checkout of the deck's release tag, from the repository's root: `docker build -f images/agent/Dockerfile --build-arg DAD_VERSION=<the deck's version> -t <registry>/<name>:<tag> .`, then push it and use its digest. Without `DAD_VERSION`, the deck warns that Claude Code's hooks run another version.

**If you customize the image**, keep the directories on its `PATH`, and the programs in them, non-writable by the agent's user (uid 1000): the deck runs programs from them as root in the sandbox.

**Build a new image and set its digest each time you upgrade the deck**: an agent or an orchestration role started from an image built from another version of the deck can fail to start. It goes from `Substrate · starting` to `Substrate · link lost`, and its pane's last line says why, such as to rebuild the agent image. The connection check does not look inside the image, so it does not catch this.

The settings belong to the deck's daemon, which keeps them in `substrate.toml` beside its `config.toml`, so every client attached to the deck shows and changes the same ones. No setting holds a secret: each is a value or a name. A deck outside a cluster has none: **Settings** shows no **Substrate** section for it, and the TUI and the CLI answer that agents run in Substrate only on a deck installed in the cluster.

## Set the deck up from the desktop app

1. Open **Settings** in the rail, then **Substrate**.
2. The section opens on the deck selected in the **Daemon** selector. When the app shows several decks in clusters, choose one in **Deck**. Each deck has its own settings.
3. Press the pencil beside a setting, type its value, and press **Save** or `Enter`. **Cancel** or `Escape` leaves it as it was, until you press **Save**: from then until the deck answers, the edit cannot be cancelled, because the deck may already have saved it. An empty value clears the setting.
4. Press **Test connection** to run the [connection check](#the-connection-check).

A refused value stays in the field with the deck's reason under it, such as `size.memory was not saved: it is not a size: give it as 4Gi, 512Mi, 20Gi or similar`, and nothing is saved. The setting being edited shows its description under the field.

By voice, say "open Substrate settings" or "test the Substrate connection" ([Voice Control](desktop/voice.md)), "sign Claude Code in with my subscription" or "use the API key for Claude Code". Values are typed, not spoken: an image reference is too easy to mishear.

## Set the deck up from the TUI

On the dashboard, press `,` to open **Substrate connection** (the `substrate_connection` key in [Keyboard Shortcuts](keyboard-shortcuts.md)); `?` lists it too. The form shows the settings of the deck the TUI is attached to.

| Key | Does |
| --- | --- |
| `Up` / `Down` (or `k` / `j`) | Select a setting |
| `Enter` | Edit the selected setting; `Enter` again saves it |
| `Ctrl+u` | Clear what you typed |
| Paste | Pastes the first line of the clipboard into the setting being edited |
| `Escape` | Cancel the edit (not once `Enter` has sent it: it waits for the deck's answer); with no edit open, close the form |
| `t` | Run the connection check |
| `PageUp` / `PageDown` | Scroll a long check, also while editing |

## Set the deck up from the CLI

These commands talk to the deck's running daemon and never start one:

```bash
dot-agent-deck substrate show                     # each setting and where its value comes from
dot-agent-deck substrate set sleep_after 10m
dot-agent-deck substrate set size.memory ""       # an empty value clears it
dot-agent-deck substrate test                     # the connection check
```

Each takes `--json`. The exit codes are 0 for done (for `test`, every piece passed), 1 for a refused value, a piece that failed, or a daemon that stopped answering, 2 when the deck is not one in a cluster, and 3 when no daemon is reachable.

The Substrate settings are for a person: run from an agent's pane, `substrate show`, `set` and `test` are refused, as the deck's other client commands are, with the limits [Set by the deck](configuration-environment.md#set-by-the-deck) describes. Use them from the TUI, the desktop app, a terminal outside the deck.

## The settings

Every client shows where each value comes from: **installed** (decided when the deck was installed in its cluster, and not changed here), **set** (stored in the file), **default** (not stored; the deck's default applies), or **unset** (not stored, no default). A required setting that is unset is marked **required**.

| Setting | Required | Default | What it is |
| --- | --- | --- | --- |
| `control_api` | installed | — | The address (`host:port`) of Substrate's control API. |
| `router` | installed | — | The address (`host:port`) of Substrate's router. |
| `atespace` | installed | — | The atespace (Substrate's namespace for agents) that holds this deck's agents, one per deck. |
| `image` | yes | — | The container image an agent runs in by default, pinned by digest (`name@sha256:` and 64 hex digits; a tag before the `@` is allowed). A tag alone, such as `registry.example.com/agent:1`, is refused, and the refusal says how to find its digest. |
| `anthropic_key_secret`, `claude_sign_in`, `claude_token_secret`, `openai_key_secret`, `git_token_secret`, `git_hosts` | no | `claude_sign_in`: `api_key` | The Kubernetes Secrets an agent's model and git credentials come from, and the git hosts: [Credentials and Network for Agents in Substrate](substrate-credentials.md). |
| `network.allow`, `network.defaults` | no | — | The sites every agent may reach: [What an agent can reach](substrate-credentials.md#what-an-agent-can-reach). |
| `checkout.max_bundle`, `checkout.import_memory` | no | `256Mi`, `2Gi` | [The size and memory limits](substrate-work.md#the-size-limit) of a project's work. |
| `size.cpu` | no | `2` | Each agent's CPU by default, in cores (`2`) or millicores (`500m`). |
| `size.memory` | no | `4Gi` | Each agent's memory by default. |
| `size.disk` | no | `20Gi` | Not applied yet: Substrate 1.0.1 cannot size an agent's durable disk, so each agent gets the cluster's default disk whatever this says. The connection check says so when it is set. |
| `sleep_after` | no | `5m` | How long an idle agent waits, with nobody viewing it and no work queued for it, before the deck puts it to sleep: `90s`, `5m`, `1h` and so on, at least `1m`, or `off` to keep agents awake (see [Sleeping agents](#sleeping-agents)). |

## The connection check

The deck runs the check and reports each piece on its own line, in the same words in every client. It changes nothing and starts no agent.

A change that could not be sent is reported as not saved, and the desktop app and the TUI keep your edit open. One sent with no answer is reported as not confirmed: it may have been saved, so check with `dot-agent-deck substrate show`, as the desktop app and the TUI do.

```text
[ok  ] Settings: Every required setting is set.
[FAIL] Control API: …
       → what to do
[skip] Atespace: Not checked: the control API is not reachable.
[note] Router identity's reach: …
The deck cannot use Substrate yet: fix what failed above, then test again.
```

`[ok  ]` passed, `[FAIL]` failed and is followed by what to do, `[skip]` was not checked because something it needs failed first, and `[note]` is information. The last line says "The deck can reach Substrate." once every piece passes.

| Piece | Passes when | When it fails |
| --- | --- | --- |
| Settings | `image` is set, and every stored value is valid | Set what is missing. |
| Control API | Substrate's control API answers over verified TLS and accepts the deck's token | Check that Substrate is running and that the deck's pod reaches it; for a refused token or a missing file, check the pod's volumes and its events. |
| Atespace | the deck's atespace exists and the deck can create and manage agents in it | Ask the cluster's Substrate admin to create the atespace and grant the deck's identity the editor role on it. |
| Router identity | the deck has its router certificate | Check the pod's volumes and its events. |
| Router | the router accepts the deck's identity: it answers the check's test request the way Substrate's router does once it has accepted it. | Check that Substrate's router is running and that the deck's pod reaches it. |
| Credentials | the deck's atespace may use Secrets in the namespace of each credential Secret you named. The line also says which agents each Secret serves, and is a `[note]` when none is named or the deck cannot read the cluster's grant. It fails on Subscription with no `claude_token_secret`. | Ask the cluster's admin to grant the atespace that namespace ([Put a key in the cluster](substrate-credentials.md#put-a-key-in-the-cluster)), or set `claude_token_secret`. |

A failing piece names its own fix in the check's output, and that line is the one to follow. Two lines are always a `[note]`: Router identity's reach (below), and Snapshots, which says what a sleeping agent's snapshot holds ([who can read it](substrate-credentials.md#what-a-sleeping-agents-snapshot-holds-and-who-can-read-it)).

## Run an agent in Substrate

Start an agent on a deck installed in the cluster as you would on any deck, from **New agent** in either client. Once the deck's Substrate settings are complete (run the connection check to make sure they work), the deck creates a sandbox for the agent in its atespace, from the `image` setting and at the `size.cpu` and `size.memory` settings, and you type to it, read it and stop it from its pane. If the settings are not complete, the agent does not start and you see which ones are missing.

A mode such as `schedule` or `dispatcher` works on files of the deck's own machine, so a deck in a cluster refuses to start one and says so. Choose **No mode** instead.

## Run an orchestration in Substrate

On a deck installed in the cluster, every role of an [orchestration](orchestration.md) runs in Substrate, each in a sandbox of its own, the orchestrator included. You change nothing in `.dot-agent-deck.toml`: open the orchestration as on any deck. The roles work as a team does elsewhere: they receive tasks through `delegate`, report with `work-done` and get mail and the doorbell as below, and each [on-demand](orchestration-on-demand.md) instance gets a sandbox too.

**A restarted role keeps its sandbox.** When a `clear = true` worker gets a fresh agent for its next task, or you run `pane restart`, the new agent starts in the same sandbox, so files it wrote there are still there. So is anything else the previous agent left behind, in its work folder or its home folder, including any program it started that outlived it: a restart is not a clean start. For a clean one, stop the agent, which deletes its sandbox, and start the role again, for example with `pane spawn`.

If Substrate cannot start a role, for example because the deck's settings are not complete, the role does not start and the deck says why. When that happens to a `clear = true` role restarted by `delegate`, `delegate` fails with that reason, the task is not delivered, and the role's current agent keeps running. Nor does a role start when the orchestration's config cannot be read, or changed since you opened it: open it again.

## What an agent's badge says

The agent's card, its row in the desktop app's Table view and its pane carry a badge that says where it runs, in both clients. An orchestration role that has ended keeps its badge in those places while it shows as `Exited`: `Substrate · link lost` when it ended because the deck lost its connection to the sandbox, plain `Substrate` otherwise.

| Badge | Means |
| --- | --- |
| `Substrate · starting` | The deck is creating the agent's sandbox and waiting for it to come up. The first agent from a new image or size takes longest, up to a few minutes; later ones start faster. |
| `Substrate` | The agent is running in Substrate and the deck is connected to it. |
| `Substrate · reconnecting` | The deck lost its connection to the sandbox and is reconnecting. The agent keeps working; what you type waits and is delivered once, and its output arrives when the connection is back. If the deck was away long enough for the agent to write a lot, the pane says that part of the output was cut. |
| `Substrate · asleep` | The agent is idle and asleep, freeing the cluster (see [Sleeping agents](#sleeping-agents)). Opening its pane, typing to it or sending it mail wakes it. |
| `Substrate · waking` | The deck is waking the agent. What you type waits and is delivered once it is awake. |
| `Substrate · wake failed` | The deck could not wake the agent; the pane's last line says why, for example that the cluster has no room for it. Type in the pane to try again. Mail for it tries again on its own. |
| `Substrate · blocked` | The agent tried to reach a site it may not reach; its card says which ([When an agent is blocked](substrate-credentials.md#when-an-agent-is-blocked)). |
| `Substrate · link lost` | The deck cannot reach the agent again, for example because its sandbox restarted, or because the sandbox never answered after it was created. The agent ends, the deck deletes the sandbox, and the pane's last line says why; an orchestration role's `Exited` card or row keeps this badge and shows that line. Start a new agent to carry on. |

**An agent's keys stay in the cluster, not on the deck, and it reaches only the sites it is allowed.** Put each key in a Kubernetes Secret and name it in the deck's settings; the agent gets a placeholder, and Substrate's gateway puts the real key on its requests. A site it may not reach shows on its card as `Blocked: <site>`, with the badge `Substrate · blocked`, and you can allow it from there. [Credentials and Network for Agents in Substrate](substrate-credentials.md) has the steps. Claude Code's card shows its status as a local agent's does.

**Mail and the doorbell reach an agent in Substrate as they reach a local one** ([Message delivery](orchestration-delivery.md)). A message the agent received is not delivered again after the connection to the sandbox drops and comes back, and while the connection is down, mail waits. A very long message arrives shortened, saying how much was left out; `dot-agent-deck inbox fetch` returns it whole.

## Sleeping agents

An idle agent in Substrate goes to sleep after a while, so it holds no CPU or memory in the cluster while nobody needs it, and wakes up where it left off when somebody does. Its card and pane read `Substrate · asleep`, as does the `PLACE` column of `dot-agent-deck daemon status`, and nothing else changes: its conversation, files and running state are all there when it wakes. Only agents in Substrate sleep: an agent on this machine or over SSH never does.

The deck puts an agent to sleep once all of these have held for the `sleep_after` delay (five minutes unless you change it):

- Its status is **Idle** or **Needs input**. An agent that is working, waiting on a command, **Blocked** or in **Error** stays awake.
- No client shows its pane. In the TUI that is a pane on screen in the active tab; in the desktop app, an open pane. A pane you have left but that is still attached does not count, and neither does its card on the dashboard. A `dot-agent-deck pane attach` counts as viewing it while it is open.
- No mail or typed message is waiting for it, and none of its own `dot-agent-deck` commands is still running.
- Nothing it started is still running: a command Claude Code started that is still going, such as a dev server or a test run, keeps it awake until that command ends.

**What wakes it:** opening its pane, typing in it, mail or a delegated task sent to it, a deck schedule that sends it a prompt, and restarting its pane. Waking usually takes a few seconds (`Substrate · waking`), and what you send meanwhile is delivered once it is awake. Stopping an agent that works on your project, or closing its pane, wakes it first to save its work.

**Change the delay or turn it off** with the `sleep_after` setting, from the deck's Substrate settings in either client (desktop app: **Settings**, **Substrate**; by voice, say "let agents sleep after ten minutes" or "keep agents awake"; TUI: the Substrate settings form) or with `dot-agent-deck substrate set sleep_after 10m` (`off` to keep agents awake, empty to go back to five minutes).

A sleeping agent is kept as a snapshot in the cluster; what it holds and who can read it is in [Credentials and Network for Agents in Substrate](substrate-credentials.md#what-a-sleeping-agents-snapshot-holds-and-who-can-read-it).

**An agent's own timer does not wake it.** An agent that waits on a timer of its own, such as Claude Code's `/loop`, pauses with it while it sleeps, and carries on only when something above wakes it. Use a deck schedule, which sends it mail, for work that has to happen on time, or set `sleep_after` to `off`.

**An older TUI or desktop app keeps agents awake:** every agent it is attached to counts as viewed and does not sleep. Update the client to let them sleep.

**What happens to the agent when a client or the deck goes away:**

- Closing the desktop app or the TUI, or detaching from the deck, leaves the agent running; attach again to find it.
- Stopping the agent, or closing its pane, deletes its sandbox, once its work on your project is saved ([Work on a Project in Agent Substrate](substrate-work.md)).
- Stopping or restarting the deck's daemon stops its Substrate agents and deletes their sandboxes, and they are not brought back when the daemon starts again, as a local agent's session is. A sandbox the daemon could not delete within a few seconds, or every sandbox of a daemon that was killed rather than stopped, stays in the cluster: list them with `kubectl ate get actors -a <atespace>` and delete them with `kubectl ate delete actor <name> -a <atespace>`.

**What does not work in Substrate yet:**

- `dispatch --dir`, `dispatch --list-targets --dir`, `schedule list` and adding, changing or removing schedules, from an agent in Substrate: each names files on the deck's machine, and is refused. `dispatch` without `--dir` works, and starts the unit from the project the deck started the agent for, on the deck's machine. The agent's other `dot-agent-deck` commands reach the deck while its connection to the deck is up, and `daemon stop` asks you first, as it does for any agent. A `delegate` or `dispatch` sent while that connection is down fails instead of reporting success; it may still arrive once the connection is back, so check before sending it again.
- Status for agents other than Claude Code: Codex and OpenCode get their API keys ([Credentials and Network for Agents in Substrate](substrate-credentials.md)), but the deck does not set them up to report their status yet, and another agent gets neither.

## What the router identity reaches

To reach agents through Substrate's router, the deck's pod has a router identity. Substrate's router checks that identity, not the atespace, so it **reaches every agent in the cluster, in every atespace**, not only this deck's. The check states this on every run as its `[note]` line. Install a deck only in a cluster where that reach is acceptable.
