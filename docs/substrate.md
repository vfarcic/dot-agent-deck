# Run Agents in Agent Substrate

DOT Deck (`dot-agent-deck`) runs agents in an [Agent Substrate](https://github.com/agent-substrate/substrate) cluster, a Kubernetes runtime that gives each AI coding agent a sandbox of its own. A deck installed in the cluster runs every agent you start there in Substrate, while you work with it from its pane as usual; a deck on your own machine runs its agents on that machine. To set such a deck up, open **Settings → Substrate** in the desktop app, press `,` on the TUI's dashboard, or run `dot-agent-deck substrate set`.

## What you bring

- **A Kubernetes cluster with Substrate installed.** DOT Deck does not install or operate Substrate; install it with [Substrate's own installer](https://github.com/agent-substrate/substrate). DOT Deck is tested against Substrate 1.0.1.
- **The agent image** the deck's agents run in, pinned by digest (`registry.example.com/agent@sha256:…`), because Substrate runs an image only by its digest. The deck's installation names it, as the `agent_image` it shows; to run a project's agents in an image of your own, set `image`. To find an image's digest, run `docker buildx imagetools inspect <image>` or `crane digest <image>`. An image of your own holds DOT Deck's own `dot-agent-deck` at `/usr/local/bin/dot-agent-deck`, at the same version as the deck, and the agent's CLI. Build it from `images/Dockerfile` in a checkout of the deck's release tag, from the repository's root: `docker build -f images/Dockerfile --target agent --build-arg DAD_VERSION=<the deck's version> -t <registry>/<name>:<tag> .`, then push it and use its digest. Without `DAD_VERSION`, the deck warns that Claude Code's hooks run another version.

**Check the cluster first** with `dot-agent-deck cluster-deck check --context <context> --namespace <namespace> --name <name>`, which says what is missing and suggests an agent size ([Check a cluster before you install](remote-kubernetes.md#check-a-cluster-before-you-install)).

**Install the deck in the cluster** with `dot-agent-deck cluster-deck prepare --context <context> --namespace <namespace> --name <name> --cpu <cores> --memory <size> --values-file deck.yaml`, which creates the deck's namespace and its link keys and prints the `helm` command that installs it; `dot-agent-deck cluster-deck owner-commands` with the same `--context`, `--namespace` and `--name` prints what a Substrate owner runs to give the deck its atespace and access. `dot-agent-deck cluster-deck verify` with the same three options then says whether the installed deck runs as it should. Then reach it from your computer as [Connect to a Deck in a Kubernetes Cluster](remote-kubernetes.md) says.

**If you build an image of your own**, keep the directories on its `PATH`, and the programs in them, non-writable by the agent's user (uid 1000): the deck runs programs from them as root in the sandbox.

**To give the agents your model keys and git tokens**, put each in a Kubernetes Secret and add `--credential FOR=REF` for it to `prepare`, such as `--credential anthropic=agent-secrets/anthropic/api-key`. The list is fixed at install ([Credentials and Network for Agents in Substrate](substrate-credentials.md)).

**When you set an image of your own, build a new one and set its digest each time you upgrade the deck**: an agent started from an image built from another version of the deck can fail to start. It goes from `Substrate · starting` to `Substrate · start failed`, and its pane's last line says why, such as to rebuild the agent image. The connection check does not look inside the image, so it does not catch this.

The settings belong to the deck's daemon, which keeps them in `substrate.toml` beside its `config.toml`, so every client attached to the deck shows and changes the same ones. No setting holds a secret: each is a value or a name. A deck outside a cluster has none: **Settings** shows no **Substrate** section for it, and the TUI and the CLI answer that agents run in Substrate only on a deck installed in the cluster.

## Set the deck up from the desktop app

1. Open **Settings** in the rail, then **Substrate**.
2. The section opens on the deck selected in the **Daemon** selector. When the app shows several decks in clusters, choose one in **Deck**. Each deck has its own settings.
3. Press the pencil beside a setting, type its value, and press **Save** or `Enter`. **Cancel** or `Escape` leaves it as it was, until you press **Save**: from then until the deck answers, the edit cannot be cancelled, because the deck may already have saved it. An empty value clears the setting.
4. Press **Test connection** to run the [connection check](#the-connection-check).

A refused value stays in the field with the deck's reason under it, such as `size.memory was not saved: it is not a size: give it as 4Gi, 512Mi, 20Gi or similar`, and nothing is saved. The setting being edited shows its description under the field.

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

The Substrate settings are for a person: run from an agent's pane, `substrate show`, `set` and `test` are refused, as the deck's other client commands are, with the limits [Set by the deck](configuration-environment.md#set-by-the-deck) describes. Use them from the TUI, the desktop app, or a terminal outside the deck. To run them on a deck in a cluster from your own computer, add `--deck <name>` ([Change a deck's Substrate settings from your computer](remote-kubernetes.md#change-a-decks-substrate-settings-from-your-computer)).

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

**The default size is the deck's own.** At its first start the deck saves the size it was installed with as `size.cpu` and `size.memory`, shown as **set**. From then on it changes only through the deck's settings: a later `helm upgrade` with another size does not change it. It cannot be cleared, only replaced with a new value. If the deck cannot save it, because its settings file cannot be read or replaced, it says so in its log and among the problems its settings show, and every new agent is refused with the reason until saving succeeds; each new agent's start tries again. Agents already running, and agents that wake from sleep, keep their size.

## The connection check

The deck runs the check and reports each piece on its own line, in the same words in every client. It changes no deck setting and starts no agent.

A change that could not be sent is reported as not saved, and the desktop app and the TUI keep your edit open. One sent with no answer is reported as not confirmed: it may have been saved, so check with `dot-agent-deck substrate show`, as the desktop app and the TUI do.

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
| Router | the router accepts the deck's identity: it answers the check's test request the way Substrate's router does once it has accepted it. | Check that Substrate's router is running and that the deck's pod reaches it. |
| Credentials | the deck's atespace may use Secrets in the namespace of each credential the deck was installed with. The line also says which agents each one serves, and is a `[note]` when there is none or the deck cannot read the cluster's grant. It does not check that a provider accepts them. | Ask the cluster's admin to grant the atespace that namespace ([Put a key in the cluster](substrate-credentials.md#put-a-key-in-the-cluster)). |
| Certificate requests | the deck's own account may not request certificates cluster-wide, in its own namespace, in `ate-system` or in the namespaces of its credentials' Secrets. Otherwise it is a `[warn]` naming each place, since such a grant lets the deck pass as any part of Substrate, or saying it could not be checked and why. The deck also checks this when it starts, and lists a warning among the Substrate settings' problems, so it shows without running the check. Agents still start. It does not see a grant in another namespace. | Ask the cluster's administrator to remove that permission. |

A failing piece names its own fix in the check's output, and that line is the one to follow. Two lines are always a `[note]`: Router identity's reach (below), and Snapshots, which says what a sleeping agent's snapshot holds ([who can read it](substrate-credentials.md#what-a-sleeping-agents-snapshot-holds-and-who-can-read-it)).

## Run an agent in Substrate

An agent in Substrate starts from a git repository, not from a directory: its sandbox has none of your files, so it clones the repository over HTTPS.

A deck in a cluster has no folders of its own to offer: neither client lists its directories or projects, starts an orchestration from a folder there, or asks to trust a project's commands. The desktop app says so where it would list projects. A script that asks the deck for them is refused with the same reason.

1. Open **New agent** on the deck, in either client (`Ctrl+n` in the TUI).
2. Give the **Repository**, such as `https://github.com/acme/widgets`. `git@github.com:acme/widgets.git` works too, and is cloned over HTTPS. **Branch** is optional and is the repository's default branch when empty. **Subdirectory**, also optional, is the folder of the repository the agent starts in.
3. Change **CPU** or **Memory** if this agent needs more or less than others. The form says where each number comes from: `the deck's default`, or `set here`.
4. Give the **Command** that starts the agent, such as `claude`. A shell is refused: a cluster deck runs agents.
5. Press **Start**. The agent loads the repository's own settings, hooks included, so pressing Start approves that for this one start.

The deck creates a sandbox for the agent in its atespace, from `image` when it is set and the installation's `agent_image` otherwise, and you type to it, read it and stop it from its pane. The agent's clone is `/deck/work/<repository>` in its sandbox. Submodules and Git LFS files are not fetched. When the clone fails, the agent does not start: its pane shows git's reason and its badge reads `Substrate · start failed` ([When an agent does not start](#when-an-agent-does-not-start)). When a stored Substrate setting is not valid, the agent does not start and you see which one.

**The agent has to be able to reach the repository's host.** It reaches `github.com` unless `network.defaults` is `off`, in which case it reaches it only with a `git:github.com` credential or `github.com` in `network.allow`; it reaches each git host the deck was installed with a credential for, the hosts in `network.allow` and the others listed in [Credentials and Network for Agents in Substrate](substrate-credentials.md); a start from a host it cannot reach is refused with a message that names it. A private repository also needs a git credential for its host, listed at install as `git:<host>`. A public one on a host the agent may reach does not. Do not put a user name, a password or a token in the URL, Branch or Subdirectory: the deck refuses it without repeating it.

Restarting the agent in its pane (`dot-agent-deck pane restart`) keeps its sandbox, its clone and whatever the previous agent left there, including any program it started that outlived it. For a clean start, close the agent and start a new one. If the deck cannot save the restart, it says so and the agent keeps running; if the restart fails after the old agent stopped, the agent stays on the deck as ended, its sandbox kept.

## Keep the agent's work

The agent's commits and files are in its sandbox and nowhere else until it pushes them, so have it push often. With a git credential for its host ([Credentials and Network for Agents in Substrate](substrate-credentials.md)), it can push its branch and open a pull request from its sandbox as it would on your machine. Ask it to, for example "commit everything, push the branch and open a pull request", and check the branch on your git host before you close the agent.

**Closing the agent** or its pane, from either client or with `dot-agent-deck close`, deletes its sandbox and everything in it that was not pushed. The TUI and the desktop app ask first and say so: `The agent's sandbox and everything in it will be deleted.` The deck does not check for work that was not pushed.

Nothing else deletes a sandbox once its agent has started. Restarting or upgrading the deck leaves the agents running ([When the deck restarts](#when-the-deck-restarts)). An agent that ends without being closed keeps its sandbox until you close it, whatever ended it: the agent exited by itself, its sandbox restarted, or the deck lost it and cannot take it back, for example after an upgrade to a DOT Deck that cannot talk to the agent's image. Such an agent stays on the deck, in the TUI and in the desktop app:

- Its badge reads `Substrate · ended`, or `Substrate · link lost` when the deck lost it, and its card reads Error with `Ended:`, why, and `Its sandbox was kept, with its clone and files. Close the agent to delete it.`
- Its pane takes no input: typing says `The agent ended and its sandbox was kept — pane is disconnected. Close it to delete the sandbox.`
- When the deck lost it, its Substrate settings list a problem naming the agent, its sandbox and why.
- Its sandbox holds its share of the cluster until you close the agent.

Neither DOT Deck nor `kubectl ate` can read a kept sandbox's files, so push often. After an upgrade to a DOT Deck that cannot talk to the agent's image, going back to the version that started the agent takes it back with its work, unless that version refuses the deck's state as written by a newer DOT Deck.

When a start goes wrong after the agent started, such as a pane that cannot open, the agent stays running and listed: open it from the dashboard, or close it. An agent that never started has no work, so closing it, or the deck when its start fails, deletes its sandbox. When the deck cannot save that an agent started, it does not start it, and its card says `Did not start: the deck could not save that the agent started`, with the reason.

The deletion can fail, for example while the cluster cannot be reached. The deck then lists it as a problem in its Substrate settings, naming the agent, its sandbox and the cluster's reason: on a `Problem:` line in the desktop app (**Settings**, **Substrate**) and in the TUI's **Substrate connection** form, and on a `problem:` line of `dot-agent-deck substrate show`. The deck tries again each time it starts, and the line goes once the sandbox is deleted. If a sandbox must be gone now, [check for it with `kubectl`](#sleeping-agents).

A close can also be refused before anything is deleted: when the deck cannot save, in its own state, that the agent is closing, for example because that storage is full or read-only. Either client then says `The agent was not closed: the deck could not record that it is closing`, with the reason, and the agent keeps running as it was. Fix what the reason names and close it again.

## What an agent's badge says

The agent's card, its row in the desktop app's Table view and its pane carry a badge that says where it runs, in both clients.

| Badge | Means |
| --- | --- |
| `Substrate · starting` | The deck is creating the agent's sandbox and waiting for it to come up. The first agent from a new image or size takes longest, up to a few minutes; later ones start faster. |
| `Substrate` | The agent is running in Substrate and the deck is connected to it. |
| `Substrate · reconnecting` | The deck lost its connection to the sandbox, or restarted, and is reconnecting. The agent keeps working; what you type waits and is delivered once, and its output arrives when the connection is back. If the deck was away long enough for the agent to write a lot, the pane says that part of the output was cut. |
| `Substrate · asleep` | The agent is idle and asleep, freeing the cluster (see [Sleeping agents](#sleeping-agents)). Opening its pane, typing to it or sending it mail wakes it. |
| `Substrate · waking` | The deck is waking the agent. What you type waits and is delivered once it is awake. |
| `Substrate · wake failed` | The deck could not wake the agent; the pane's last line says why, for example that the cluster has no room for it. Type in the pane to try again. Mail for it tries again on its own. |
| `Substrate · blocked` | The agent tried to reach a site it may not reach; its card says which ([When an agent is blocked](substrate-credentials.md#when-an-agent-is-blocked)). |
| `Substrate · start failed` | The agent never started, for example because the cluster has no room for it or its repository could not be cloned. The card says `Did not start:` and why ([When an agent does not start](#when-an-agent-does-not-start)). Close it and start a new one. |
| `Substrate · link lost` | The deck cannot reach the agent again after it started, for example because its sandbox restarted or the deck was upgraded to a DOT Deck that cannot talk to the agent's image. The agent ends and the deck keeps its sandbox: the card says `Ended:` and why, and the pane's last line says the same ([Keep the agent's work](#keep-the-agents-work)). Close the agent to delete the sandbox, and start a new one to carry on. When the agent is an orchestration role, its ended card in the TUI and its row in the desktop app say **Exited** and `its Substrate link was lost`. |
| `Substrate · ended` | The agent ended by itself and was not closed. The deck keeps its sandbox until you close the agent ([Keep the agent's work](#keep-the-agents-work)). |

### When an agent does not start

An agent whose start fails for good stays on the deck, so you can read why: the cluster has no room for it, Substrate refused its sandbox, its sandbox never answered after it was created, its image was built for another version of the deck, or its repository could not be cloned. Its badge reads `Substrate · start failed`, its card says `Did not start:` with the reason, and its pane's last line gives the same reason, in the TUI and in the desktop app. The pane takes no input: the TUI marks it disconnected and the desktop app's terminal says `The agent did not start — pane is disconnected. Close it to start over.` Close the agent as any other, from its card or pane in either client, fix what the reason names, and start a new one.

**An agent's keys stay in the cluster, not on the deck, and it reaches only the sites it is allowed.** Put each key in a Kubernetes Secret and list it when you install the deck; the agent gets a placeholder, and Substrate's gateway puts the real key on its requests. A site it may not reach shows on its card as `Blocked: <site>`, with the badge `Substrate · blocked`, and you can allow it from there. [Credentials and Network for Agents in Substrate](substrate-credentials.md) has the steps. Claude Code's card shows its status as a local agent's does.

**Mail and the doorbell reach an agent in Substrate as they reach a local one** ([Message delivery](orchestration-delivery.md)). A message the agent received is not delivered again after the connection to the sandbox drops and comes back, and while the connection is down, mail waits. A very long message arrives shortened, saying how much was left out; `dot-agent-deck inbox fetch` returns it whole.

## Sleeping agents

An idle agent in Substrate goes to sleep after a while, so it holds no CPU or memory in the cluster while nobody needs it, and wakes up where it left off when somebody does. Its card and pane read `Substrate · asleep`, and so does the `PLACE` column of `dot-agent-deck daemon status`. Nothing else changes: its conversation, files and running state are all there when it wakes. Only agents in Substrate sleep: an agent on this machine or over SSH never does.

The deck puts an agent to sleep once all of these have held for the `sleep_after` delay (five minutes unless you change it):

- Its status is **Idle** or **Needs input**. An agent that is working, waiting on a command, **Blocked** or in **Error** stays awake.
- No client shows its pane. In the TUI that is a pane on screen in the active tab; in the desktop app, an open pane. A pane you have left but that is still attached does not count, and neither does its card on the dashboard. A `dot-agent-deck pane attach` counts as viewing it while it is open.
- No mail or typed message is waiting for it, and none of its own `dot-agent-deck` commands is still running.
- Nothing it started is still running: a command Claude Code started that is still going, such as a dev server or a test run, keeps it awake until that command ends.

**What wakes it:** opening its pane, typing in it, mail sent to it, and restarting its pane. Waking usually takes a few seconds (`Substrate · waking`), and what you send meanwhile is delivered once it is awake.

**Change the delay or turn it off** with the `sleep_after` setting, from the deck's Substrate settings in either client (desktop app: **Settings**, **Substrate**; TUI: the Substrate settings form) or with `dot-agent-deck substrate set sleep_after 10m` (`off` to keep agents awake, empty to go back to five minutes).

A sleeping agent is kept as a snapshot in the cluster; what it holds and who can read it is in [Credentials and Network for Agents in Substrate](substrate-credentials.md#what-a-sleeping-agents-snapshot-holds-and-who-can-read-it).

**An agent's own timer does not wake it.** An agent that waits on a timer of its own, such as Claude Code's `/loop`, pauses with it while it sleeps, and carries on only when something above wakes it. Set `sleep_after` to `off` for an agent that has to work on time.

**An older TUI or desktop app keeps agents awake:** every agent it is attached to counts as viewed and does not sleep. Update the client to let them sleep.

**What happens to the agent when a client or the deck goes away:**

- Closing the desktop app or the TUI, or detaching from the deck, leaves the agent running; attach again to find it.
- Closing the agent, or its pane, deletes its sandbox and everything in it, so have the agent push its work first ([Keep the agent's work](#keep-the-agents-work)). An agent that ends without being closed keeps its sandbox until you close it. When the cluster refuses the deletion or cannot be reached, the sandbox stays and the deck lists it as a problem in its Substrate settings ([Keep the agent's work](#keep-the-agents-work)).
- Stopping, restarting or upgrading the deck's daemon, even killing it, leaves its Substrate agents running in their sandboxes, and the deck takes them back when it starts again ([When the deck restarts](#when-the-deck-restarts)). While the deck is stopped they keep running, and the ones that are awake keep their CPU and memory: close the agents you no longer need before you stop the deck for good.

To find sandboxes that stayed, list them with `kubectl ate get actors -a <atespace>`, and delete one with `kubectl ate delete actor <name> -a <atespace>`.

## When the deck restarts

A deck in a cluster keeps its agents across a restart of the deck, an upgrade or a restart of its pod included: each agent keeps running in its sandbox while the deck is away, and the deck takes it back when it starts again. Nothing is started again: the agent keeps its conversation, its files and whatever it was doing.

What you see, in the TUI and in the desktop app alike:

- While the deck is away, the clients lose it as they lose any deck, and reconnect once it is back. The agent is listed as before, with the same name, and a pane you had open stays open, in the TUI and in the desktop app. Its badge reads `Substrate · reconnecting` until the deck reaches it, then `Substrate`. However long that takes, the deck keeps trying and keeps the sandbox, with the work in it. An agent that was asleep stays asleep.
- The agent's card in the TUI, and its pane's header in the desktop app, say `DOT Deck restarted: earlier output is gone; check your last input arrived.` The line stays there while the agent runs under this deck, whatever the agent draws in its pane. The output from before the restart is not in the pane: the deck asks the agent to redraw its screen, and some of its last output may show twice.
- What you typed just before the restart may or may not have reached the agent; what you type after it arrives once.
- An agent whose repository was still being cloned goes on starting. If the clone then fails, its pane says why, as without a restart.
- Its card shows the status it last reported, such as Needs Input or Idle, until it reports a new one. While it was working, the card says Thinking, without the tool it was running.
- Messages sent to the agent that it had not confirmed are not sent again. The line below the restart line names them: `May not have arrived, not sent again: …`, naming up to three message ids and counting the others; the deck keeps the 16 most recent. Ask their senders to send them again if they are still needed.
- The sites you allowed for the agent alone stay allowed. If the deck could not save an allow, for example because its state volume was full, the allow said so when you gave it: that site is allowed only until the deck restarts, so allow it again afterwards. Restarting the agent's pane starts it again in the same folder of its clone, with what it left there.
- A `dot-agent-deck` command the agent was running against the deck can fail. Its message says that the deck may already have done it, so the agent should check before it runs it again. A command the agent starts while the deck is coming back waits a few seconds for it.
- Statuses the agent reported while the deck was away reach the deck when it is back. After a long time away, only the latest ones do.
- An agent whose sandbox restarted while the deck was away cannot be taken back. The same goes for an agent whose pane was being restarted as the deck went, for one whose sandbox runs an agent image too old to be taken back, and for one whose image the new DOT Deck cannot talk to. Its pane ends at `Substrate · link lost` and says why, and the deck keeps its sandbox until you close the agent ([Keep the agent's work](#keep-the-agents-work)).
- An agent that had ended by itself before the deck restarted is listed again as ended, with its sandbox kept.

The deck keeps what it needs for this in its state directory, on the deck's volume. If it finds state written by a newer DOT Deck, it does not start and says `This deck's saved state was written by a newer DOT Deck. Upgrade the deck again.`; if the list of its agents cannot be read, it does not start and names the file. Moving that file away lets the deck start without those agents, whose sandboxes you then delete with `kubectl`, as above.

**What does not work in Substrate yet:**

- Anything that starts an agent from a directory of the deck's machine: orchestrations and their on-demand instances, `dispatch`, scheduled prompts that start an agent, and the **New agent** modes such as `schedule` and `dispatcher`. A deck in a cluster refuses them, and its **New agent** form offers none of them.
- `schedule list` and adding, changing or removing schedules, from an agent in Substrate. The agent's other `dot-agent-deck` commands reach the deck while its connection to the deck is up, and `daemon stop` asks you first, as it does for any agent.
- What an agent used, in [telemetry](telemetry.md): its run is exported without tokens and cost, and an agent it starts in its own terminal, such as `codex exec`, gets no run of its own.
- Status for agents other than Claude Code: Codex and OpenCode get their API keys ([Credentials and Network for Agents in Substrate](substrate-credentials.md)), but the deck does not set them up to report their status yet, and another agent gets neither.

## What the router identity reaches

To reach agents through Substrate's router, the deck's pod has a router identity. Substrate's router checks that identity, not the atespace, so it **reaches every agent in the cluster, in every atespace**, not only this deck's. The check states this on every run as its `[note]` line. Install a deck only in a cluster where that reach is acceptable.
