# Run Agents in Agent Substrate

DOT Deck (`dot-agent-deck`) runs agents in an [Agent Substrate](https://github.com/agent-substrate/substrate) cluster, a Kubernetes runtime that gives each AI coding agent a sandbox of its own. A deck installed in the cluster runs every agent you start there in Substrate, while you work with it from its pane as usual; a deck on your own machine runs its agents on that machine. To set such a deck up, open **Settings → Substrate** in the desktop app, press `,` on the TUI's dashboard, or run `dot-agent-deck substrate set`.

## What you bring

- **A Kubernetes cluster with Substrate installed.** DOT Deck does not install or operate Substrate; install it with [Substrate's own installer](https://github.com/agent-substrate/substrate). DOT Deck is tested against Substrate 1.0.1.
- **The agent image** the deck's agents run in, pinned by digest (`registry.example.com/agent@sha256:…`). The installation names it as `agent_image`; for a project's own image, set `image`. To find an image's digest, run `docker buildx imagetools inspect <image>` or `crane digest <image>`. To build one, take a checkout of the deck's release tag and run, at its root, `docker build -f images/Dockerfile --target agent --build-arg DAD_VERSION=<the deck's version> -t <registry>/<name>:<tag> .`, then push it and use its digest.

**Install the deck in the cluster** with `dot-agent-deck cluster-deck prepare --context <context> --namespace <namespace> --name <name> --cpu <cores> --memory <size> --values-file deck.yaml`, which creates the deck's namespace and link keys and prints the `helm` command that installs it. `cluster-deck check`, with the same options, says beforehand what the cluster is missing, `cluster-deck owner-commands` prints what a Substrate owner runs to give the deck access, and `cluster-deck verify` says afterwards whether the deck runs as it should. Then reach it from your computer as [Connect to a Deck in a Kubernetes Cluster](remote-kubernetes.md) says.

**In an image of your own**, make the directories on its `PATH`, and the programs in them, non-writable by the agent's user (uid 1000).

**To give the agents your model keys and git tokens**, put each in a Kubernetes Secret and add `--credential FOR=REF` for it to `prepare`, such as `--credential anthropic=agent-secrets/anthropic/api-key`. The list is fixed at install ([Credentials and Network for Agents in Substrate](substrate-credentials.md)).

**When you set an image of your own, build a new one and set its digest each time you upgrade the deck**: an agent started from an image of another version of the deck can fail to start, and its pane's last line then says why.

The settings belong to the deck, so every client attached to it shows and changes the same ones. No setting holds a secret. A deck outside a cluster has none.

## Set the deck up from the desktop app

1. Open **Settings** in the rail, then **Substrate**.
2. The section opens on the deck selected in the **Daemon** selector. When the app shows several decks in clusters, choose one in **Deck**. Each deck has its own settings.
3. Press the pencil beside a setting, type its value, and press **Save** or `Enter`. **Cancel** or `Escape` leaves it as it was. After **Save** the edit cannot be cancelled. An empty value clears the setting. A setting marked **set at install** has no pencil: the button beside it opens [Change install settings](remote-kubernetes.md#change-install-settings).
4. Press **Test connection** to run the [connection check](#the-connection-check).

A refused value stays in the field with the deck's reason under it, and nothing is saved.

## Set the deck up from the TUI

On the dashboard, press `,` to open **Substrate connection** (the `substrate_connection` key in [Keyboard Shortcuts](keyboard-shortcuts.md)); `?` lists it too. The form shows the settings of the deck the TUI is attached to.

| Key | Does |
| --- | --- |
| `Up` / `Down` (or `k` / `j`) | Select a setting |
| `Enter` | Edit the selected setting; `Enter` again saves it. On a setting marked **set at install**, open [Change install settings](remote-kubernetes.md#change-install-settings) |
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
dot-agent-deck substrate set size.memory 16Gi
dot-agent-deck substrate set image ""             # an empty value clears it
dot-agent-deck substrate test                     # the connection check
```

Each takes `--json`. The exit codes are 0 for done (for `test`, every piece passed), 1 for a refused value, a piece that failed, or a daemon that stopped answering, 2 when the deck is not one in a cluster, and 3 when no daemon is reachable.

The Substrate settings are for a person: from an agent's pane, `substrate show`, `set` and `test` are refused like the deck's other client commands, with the limits [Set by the deck](configuration-environment.md#set-by-the-deck) describes. Use them from the TUI, the desktop app, or a terminal outside the deck. To run them on a deck in a cluster from your own computer, add `--deck <name>` ([Change a deck's Substrate settings from your computer](remote-kubernetes.md#change-a-decks-substrate-settings-from-your-computer)).

## The settings

Every client shows where each value comes from: **set at install** (decided when the deck was installed in its cluster, and not changed here), **set** (stored in the file), **default** (not stored; the deck's default applies), or **unset** (not stored, no default). No setting is required: unset, `image` is the installation's `agent_image`.

| Setting | Set by | Default | What it is |
| --- | --- | --- | --- |
| `control_api` | the installation | — | The address (`host:port`) of Substrate's control API. |
| `router` | the installation | — | The address (`host:port`) of Substrate's router. |
| `atespace` | the installation | — | The atespace (Substrate's namespace for agents) that holds this deck's agents, one per deck. |
| `agent_image` | the installation | — | The container image agents run in unless `image` is set, pinned by digest. |
| `credentials.<for>` | the installation | — | One line for each credential the deck was installed with, such as `credentials.anthropic`, with the Kubernetes Secret that holds it, or `credentials` with `none`: [Credentials and Network for Agents in Substrate](substrate-credentials.md). |
| `image` | you | `agent_image` | A project's own container image for its agents, in place of `agent_image`, pinned by digest (`name@sha256:` and 64 hex digits; a tag before the `@` is allowed). A tag alone, such as `registry.example.com/agent:1`, is refused, and the refusal says how to find its digest. |
| `network.allow`, `network.defaults` | you | — | The sites every agent may reach: [What an agent can reach](substrate-credentials.md#what-an-agent-can-reach). |
| `size.cpu` | you | the installation's, saved at the first start | An agent's CPU, in cores with up to three decimals (`2`, `1.5`, `0.001`) or millicores (`500m`), unless its start names another. |
| `size.memory` | you | the installation's, saved at the first start | An agent's memory, as whole bytes or with a unit and up to three decimals (`8Gi`, `1.5Gi`, `512Mi`), unless its start names another. |
| `sleep_after` | you | `5m` | How long an idle agent waits, with nobody viewing it and no work queued for it, before the deck puts it to sleep: `90s`, `5m`, `1h` and so on, at least `1m`, or `off` to keep agents awake (see [Sleeping agents](#sleeping-agents)). |

**The default size is the deck's own.** At its first start the deck saves the size it was installed with as `size.cpu` and `size.memory`, shown as **set**. From then on only the deck's settings change it, not a later `helm upgrade`. It cannot be cleared, only replaced. Agents already running, and agents that wake from sleep, keep their size.

## The connection check

The deck runs the check and reports each piece on its own line, in the same words in every client. It changes no deck setting and starts no agent.

When a change is reported as not confirmed, it may have been saved: check with `dot-agent-deck substrate show`.

```text
[ok  ] Settings: Every setting is valid.
[FAIL] Control API: …
       → what to do
[skip] Atespace: Not checked: the control API is not reachable.
[note] Router identity's reach: …
The deck cannot use Substrate yet: fix what failed above, then test again.
```

`[ok  ]` passed, `[FAIL]` failed and is followed by what to do, `[skip]` was not checked because something it needs failed first, `[note]` is information, and `[warn]` is a risk to fix that does not stop agents from starting. The last line says "The deck can reach Substrate." once every piece passes.

| Piece | Passes when | When it fails |
| --- | --- | --- |
| Settings | every stored value is valid | Set a valid value, or clear the setting. |
| Control API | Substrate's control API answers over verified TLS and accepts the deck's token | Check that Substrate is running and that the deck's pod reaches it; for a refused token or a missing file, check the pod's volumes and its events. |
| Atespace | the deck's atespace exists and the deck can create and manage agents in it | Ask the cluster's Substrate admin to create the atespace and grant the deck's identity the editor role on it. |
| Router identity | the deck has its router certificate | Check the pod's volumes and its events. |
| Router | the router answers and accepts the deck's identity | Check that Substrate's router is running and that the deck's pod reaches it. |
| Credentials | the deck's atespace may use Secrets in the namespace of each credential the deck was installed with. It also says which agents each serves, and is a `[note]` when there is none or the grant cannot be read. It does not check that a provider accepts them. | Ask the cluster's admin to grant the atespace that namespace ([Put a key in the cluster](substrate-credentials.md#put-a-key-in-the-cluster)). |
| Certificate requests | the deck's own account may not request certificates that would let it pass as another part of Substrate. Otherwise it is a `[warn]` naming where, or saying it could not be checked; agents still start. | Ask the cluster's administrator to remove that permission. |

Two lines are always a `[note]`: Router identity's reach (below), and Snapshots, which says what a sleeping agent's snapshot holds ([who can read it](substrate-credentials.md#what-a-sleeping-agents-snapshot-holds-and-who-can-read-it)).

## Run an agent in Substrate

An agent in Substrate, or a team of them, starts from a git repository, not from a directory: its sandbox has none of your files, so it clones the repository over HTTPS.

1. Open **New agent** on the deck, in either client (`Ctrl+n` in the TUI).
2. Give the **Repository**, such as `https://github.com/acme/widgets`. `git@github.com:acme/widgets.git` works too, and is cloned over HTTPS. **Branch** is optional and is the repository's default branch when empty. **Subdirectory**, also optional, is the folder of the repository the agent starts in; it cannot be a link, or be reached through one.
3. Under **Start**, choose **one agent**, **a team from the repository**, which is one of the orchestrations in its `.dot-agent-deck.toml` ([Start a Team from a Repository](substrate-teams.md)), or **a dispatcher**, an agent that starts other work when you ask it to ([Let an agent dispatch work](substrate-teams.md#let-an-agent-dispatch-work)).
4. For one agent or a dispatcher, give the **Command** that starts it, such as `claude`; a shell is refused. Change **CPU** or **Memory** if it needs more or less than others; for a team, they are for [each agent](substrate-teams.md#how-big-each-sandbox-is). For a team, **Task** is what its orchestrator is told to do, and can stay empty.
5. Press **Review**. The deck reads the repository and shows what would run: each agent with its command and credentials, the commit, and whether a person approved it before.
6. Press **Start** (`s` in the TUI). That approves what is shown on this deck, for later starts too.

**The deck asks again** when something that decides what the agents may do changes, such as a command, a credential or a script the command runs. Other changes since the last start, such as a prompt, are only listed. **Revoke trust** (`r`), in the same review, takes the approval back, and a start an agent asked for waits for a person as `1 approval waiting`: [What asks you again, and what is only listed](substrate-teams.md#what-asks-you-again-and-what-is-only-listed) covers all three, for one agent as for a team.

The deck creates a sandbox for the agent in its atespace, from `image` or else `agent_image`, and you type to it, read it and stop it from its pane. The agent's clone is `/deck/work/<repository>` in its sandbox. Submodules and Git LFS files are not fetched. When the clone fails, [the agent does not start](#when-an-agent-does-not-start) and its pane shows git's reason. When a stored Substrate setting is not valid, the agent does not start and you see which one.

**The agent has to be able to reach the repository's host.** It reaches each git host the deck was installed with a credential for, the hosts in `network.allow`, `github.com` unless `network.defaults` is `off`, and the others listed in [Credentials and Network for Agents in Substrate](substrate-credentials.md); a start from a host it cannot reach is refused with a message that names it. A private repository also needs a git credential for its host, listed at install as `git:<host>`. Do not put a user name, a password or a token in the URL, Branch or Subdirectory: the deck refuses it without repeating it.

Restarting the agent in its pane (`dot-agent-deck pane restart`) keeps its sandbox, its clone and whatever the previous agent left there, including any program it started that outlived it. For a clean start, close the agent and start a new one.

## Keep the agent's work

The agent's commits and files exist only in its sandbox until it pushes them, so have it push often. With a [git credential](substrate-credentials.md) for its host, it can push its branch and open a pull request from its sandbox. Ask it to, for example "commit everything, push the branch and open a pull request", and check the branch on your git host before you close the agent.

**Closing the agent** or its pane, from either client or with `dot-agent-deck close`, deletes its sandbox and everything not pushed. The TUI and the desktop app ask first: `The agent's sandbox and everything in it will be deleted.` The deck does not check for work that was not pushed.

A team that does not start completely closes the roles that had started, which deletes their sandboxes; the message names them, and any it could not close. Nothing else deletes a sandbox once its agent has started. Restarting or upgrading the deck leaves the agents running ([When the deck restarts](#when-the-deck-restarts)). An agent that ends without being closed keeps its sandbox until you close it, whether it exited, its sandbox restarted, or the deck lost it (for example after an upgrade to a DOT Deck that cannot talk to its image). Such an agent stays on the deck, in the TUI and in the desktop app:

- Its badge reads `Substrate · ended`, or `Substrate · link lost` when the deck lost it, and its card or row says why and that its sandbox was kept.
- Its pane takes no input.
- Its sandbox holds its share of the cluster until you close the agent.

The sandbox is not kept when it ended itself: it [ran out of memory](#when-an-agent-runs-out-of-memory), it failed, or somebody deleted it. The agent stays listed with `Stopped:` or `Ended:`, the reason and that what it had not pushed is lost, until you close it.

Nothing can read a kept sandbox's files, so push often. After an upgrade to a DOT Deck that cannot talk to the agent's image, going back to the version that started the agent can take it back with its work.

When the deletion fails, for example because the cluster cannot be reached, the deck lists it on a `Problem:` line of its Substrate settings and in `dot-agent-deck substrate show`, and tries again every hour and each time it starts. If a sandbox must be gone now, [check for it with `kubectl`](#sleeping-agents).

When the deck cannot record that an agent is closing (its storage is full, say), either client says `The agent was not closed: the deck could not record that it is closing`, with the reason, and the agent keeps running. Fix what the reason names and close it again.

## What an agent's badge says

The agent's card in the TUI, its row in the desktop app and its pane in both carry a badge that says where it runs.

| Badge | Means |
| --- | --- |
| `Substrate · starting` | The deck is creating the agent's sandbox and waiting for it to come up. The first agent from a new image or size takes longest, up to a few minutes; later ones start faster. |
| `Substrate` | The agent is running in Substrate and the deck is connected to it. |
| `Substrate · reconnecting` | The deck lost its connection to the sandbox, or restarted, and is reconnecting. The agent keeps working; what you type waits and is delivered once, and its output arrives when the connection is back. |
| `Substrate · asleep` | The agent is idle and asleep, freeing the cluster (see [Sleeping agents](#sleeping-agents)). Opening its pane, typing to it or sending it mail wakes it. |
| `Substrate · waking` | The deck is waking the agent. What you type waits and is delivered once it is awake. |
| `Substrate · wake failed` | The deck could not wake the agent; the pane's last line says why, for example that the cluster has no room for it. Type in the pane to try again. Mail for it tries again on its own. |
| `Substrate · blocked` | The agent tried to reach a site it may not reach; its card or row says which ([When an agent is blocked](substrate-credentials.md#when-an-agent-is-blocked)). |
| `Substrate · start failed` | The agent never started; its card or row says why ([When an agent does not start](#when-an-agent-does-not-start)). |
| `Substrate · link lost` | The deck lost the agent after it started, for example because its sandbox restarted, failed or was deleted. The card or row and the pane's last line say why, and whether the sandbox was kept until you close the agent ([Keep the agent's work](#keep-the-agents-work)). Start a new one to carry on. |
| `Substrate · out of memory` | The agent used more memory than its sandbox has, and was stopped ([When an agent runs out of memory](#when-an-agent-runs-out-of-memory)). |
| `Substrate · ended` | The agent ended by itself and was not closed. The deck keeps its sandbox until you close the agent ([Keep the agent's work](#keep-the-agents-work)). |

### When an agent does not start

An agent whose start fails for good stays on the deck, so you can read why: no room in the cluster, a sandbox that never answered, an image built for another version of the deck, or a clone that failed. Its badge reads `Substrate · start failed`, and its card or row (`Did not start:`) and its pane's last line give the reason, in both clients. It stays there after the deck restarts too, until you close it.

**Start it again** once you fixed what the reason names: press **Start again** on its row or in its pane in the desktop app, or select its card and press `t` in the TUI. **New agent** opens filled in with what you gave it the first time, so you can change something, such as a smaller **Memory** when the cluster has no room. **Review** reads the repository's newest commit and says that the agent that did not start is closed, and **Start** closes it and starts the new one.

For a team, **Start again** is on its orchestrator, and starting again closes the whole team that did not start, with its sandboxes. An agent or a team that ran once has **Close** instead, because its sandbox may hold work; the one exception is an agent that [ran out of memory](#when-an-agent-runs-out-of-memory). It is not offered either for a worker alone or for something an agent started: the orchestrator is told why a worker did not start, and the agent that dispatched work is told why its unit did not. When the cluster had no room, the message says that the agent can start it again itself once another agent has finished or was closed, or with a smaller size: a dispatcher closes the unit and dispatches it again, and an orchestrator whose team starts its workers as needed delegates to the role again. You approve nothing again while the repository is approved. The worker of a team that starts all its roles at once is not started again alone: start the team again. Close what did not start yourself: in the desktop app **Close** beside the team's name on the Dashboard closes the whole team, the roles that did not start or ended included, and in the TUI press `Ctrl+w` in the team's tab.

**If the new start does not begin**, press **Start** again. The form keeps everything while the deck reads or refuses it, and nothing is closed before the deck accepted the new start. When the sandboxes of what did not start still hold the cluster's room, the new one can fail for that reason: start it again once they are gone.

### When an agent runs out of memory

A working agent in Substrate shows what it uses of its sandbox, such as `Using 1.3 CPU, 6.1Gi of 8Gi`: in its pane's header in the desktop app, and on its card in the TUI when there is room. From nine tenths of its memory on it reads `Using 7.4Gi of 8Gi: close to its limit`, on its row in the desktop app too, and its pane's header in the desktop app and its card in the TUI add `A running agent keeps its size. Have it push its work, then start a new one with more memory.` You can also have it stop what it does not need. An agent that is asleep, starting or reconnecting shows no use.

An agent that uses more than its memory is stopped by the cluster. Its badge reads `Substrate · out of memory`, and its card or row says `Stopped: it used more than its 8Gi of memory. What it had not pushed is lost.` If it had slept before, the cluster has a snapshot of it, but DOT Deck offers no way back to it.

**Start again larger**, on its row or in its pane in the desktop app, or `t` on its card in the TUI, opens **New agent** filled in with what you gave it and with twice the memory, which you can change. **Start** closes the stopped agent and starts the new one from the repository, so it goes on from what was pushed. It is offered for one agent or dispatcher that you started. For a team's worker or a dispatched agent, the orchestrator or the dispatcher is told and can start another with more memory. When an orchestrator was stopped, have its workers push before you close the team.

The deck refuses to start with a command, a task or a name that looks like it holds a token or a key, from you or from an agent.

**An agent's keys stay in the cluster, not on the deck, and it reaches only the sites it is allowed.** A site it may not reach shows on its card or row as `Blocked: <site>`, and you can allow it there ([Credentials and Network for Agents in Substrate](substrate-credentials.md)). Claude Code shows its status as a local agent's does.

**Mail and the doorbell reach an agent in Substrate as they reach a local one** ([Message delivery](orchestration-delivery.md)); while the connection to its sandbox is down, mail waits. A very long message arrives shortened, and `dot-agent-deck inbox fetch` returns it whole.

## Sleeping agents

An idle agent in Substrate goes to sleep after a while, holding no CPU or memory in the cluster, and wakes where it left off when needed. Its card or row and its pane read `Substrate · asleep`, and so does the `PLACE` column of `dot-agent-deck daemon status`. Nothing else changes: its conversation, files and running state are all there when it wakes. Only agents in Substrate sleep: an agent on this machine or over SSH never does.

The deck puts an agent to sleep once all of these have held for the `sleep_after` delay (five minutes unless you change it):

- Its status is **Idle** or **Needs input**. An agent that is working, waiting on a command, **Blocked** or in **Error** stays awake.
- No client shows its pane. In the TUI that is a pane on screen in the active tab; in the desktop app, an open pane. A `dot-agent-deck pane attach` counts too while it is open.
- No mail or typed message is waiting for it, and none of its own `dot-agent-deck` commands is still running.
- Nothing it started is still running: a command Claude Code started that is still going, such as a dev server or a test run, keeps it awake until that command ends.

**What wakes it:** opening its pane, typing in it, mail sent to it, and restarting its pane. Waking usually takes a few seconds (`Substrate · waking`), and what you send meanwhile is delivered once it is awake.

**Change the delay or turn it off** with the `sleep_after` setting, in either client or with `dot-agent-deck substrate set sleep_after 10m` (`off` to keep agents awake, empty to go back to five minutes).

A sleeping agent is kept as [a snapshot in the cluster](substrate-credentials.md#what-a-sleeping-agents-snapshot-holds-and-who-can-read-it).

**An agent's own timer does not wake it.** One that waits on a timer of its own, such as Claude Code's `/loop`, pauses while it sleeps. Set `sleep_after` to `off` for an agent that has to work on time.

An older TUI or desktop app keeps every agent it is attached to awake: update it.

**What happens to the agent when a client or the deck goes away:**

- Closing the desktop app or the TUI, or detaching from the deck, leaves the agent running; attach again to find it.
- Stopping, restarting or upgrading the deck leaves its agents running ([When the deck restarts](#when-the-deck-restarts)), and the ones that are awake keep their CPU and memory: close the agents you no longer need before you stop the deck for good.

To find sandboxes that stayed, list them with `kubectl ate get actors -a <atespace>`, and delete one with `kubectl ate delete actor <name> -a <atespace>`.

**The deck cleans up after itself once an hour.** A sandbox that belongs to the deck but is not in its list of agents is named on a `Problem:` line of its Substrate settings, in either client and in `dot-agent-deck substrate show`, and deleted about an hour later, **with any work in it that was not pushed**. A sandbox in the deck's atespace that this deck did not make is only named, with the command that deletes it: that is what a deck whose storage was lost leaves behind. While one is there the deck keeps its unused agent templates too, since that sandbox may need one, so delete it once nothing uses it, and give each deck an atespace of its own. When the deck cannot get the whole list from the cluster, it skips this clean-up and says why; a sandbox whose deletion failed when you closed its agent is still tried again. An agent start in a size nobody used for an hour can take some seconds longer, unless it is the default size.

## When the deck restarts

A deck in a cluster keeps its agents across a restart of the deck, an upgrade or a restart of its pod included: each agent keeps running in its sandbox while the deck is away, and the deck takes it back when it starts again. Nothing is started again: the agent keeps its conversation, its files and whatever it was doing.

What you see, in the TUI and in the desktop app alike:

- While the deck is away, the clients reconnect as they do to any deck. The agent is listed as before, and a pane you had open stays open. Its badge reads `Substrate · reconnecting` until the deck reaches it, then `Substrate`. An agent that was asleep stays asleep.
- The agent's card in the TUI, and its pane's header in the desktop app, say `DOT Deck restarted: earlier output is gone; check your last input arrived.` Some of its last output may show twice.
- What you typed just before the restart may or may not have reached the agent; what you type after it arrives once.
- Messages sent to the agent that it had not confirmed are not sent again. The line below the restart line names them: `May not have arrived, not sent again: …`. Ask their senders to send them again if they are still needed.
- The sites you allowed for the agent alone stay allowed, unless the deck said it could not save one.
- A `dot-agent-deck` command the agent was running against the deck can fail, saying that the deck may already have done it.
- An agent whose sandbox restarted while the deck was away cannot be taken back, and neither can one whose pane was being restarted or whose image the new DOT Deck cannot talk to. Its pane ends at `Substrate · link lost` and says why, and its sandbox is kept.

If the deck does not start and says `This deck's saved state was written by a newer DOT Deck. Upgrade the deck again.`, do that. If the list of its agents cannot be read, it names the file: moving that file away lets the deck start without those agents. **Their sandboxes, with any work in them that was not pushed, are then deleted once the deck has restarted again**: until that restart the deck only names them on a `Problem:` line of its Substrate settings, and after it the deck deletes them about an hour after it has named them again. To keep them, [put the list of agents back](remote-kubernetes.md#put-the-list-of-agents-back) before then.

**What does not work in Substrate yet:**

- Anything that starts an agent from a directory of the deck's machine, such as `dispatch --dir`. A deck in a cluster refuses it.
- [Schedules](scheduled-tasks.md). A deck in a cluster has none, so neither client offers them on it, and `dot-agent-deck schedule`, in one of its agents or in the deck's own pod, says so and changes nothing. The agent's other `dot-agent-deck` commands reach the deck while its connection to the deck is up, and `daemon stop` asks you first, as it does for any agent.
- What an agent used, in [telemetry](telemetry.md): its run is exported without tokens and cost, and an agent it starts in its own terminal, such as `codex exec`, gets no run of its own.
- The deck's own checks of the pull requests and issues an agent names in its [Brief](brief.md). Ask the agent to use ordinary links there; the rest of Brief works.
- **Idle** when you interrupt Claude Code with `Esc` or `Ctrl+C`: it keeps the status it had until your next prompt.
- Status for agents other than Claude Code: Codex and OpenCode get their API keys, but the deck does not set them up to report their status yet, and another agent gets neither. Such an agent does not take a task sent to it by itself either: ask it in its pane to run `dot-agent-deck inbox fetch`.

## What the router identity reaches

To reach agents through Substrate's router, the deck's pod has a router identity. Substrate's router checks that identity, not the atespace, so it **reaches every agent in the cluster, in every atespace**, not only this deck's. The check states this on every run as its `[note]` line. Install a deck only in a cluster where that reach is acceptable.
