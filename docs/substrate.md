# Run Agents in Agent Substrate

DOT Deck (`dot-agent-deck`) can connect a deck to an [Agent Substrate](https://github.com/agent-substrate/substrate) cluster, a Kubernetes runtime that runs AI coding agents in their own sandboxes. Connect a deck once, then choose **Run in: Substrate** in the **New agent** form to run that agent in the cluster instead of on the deck's machine, while you work with it from its pane as usual. To connect, open **Settings → Substrate** in the desktop app, press `,` on the TUI's dashboard, or run `dot-agent-deck substrate show`.

## What you bring

- **A Kubernetes cluster with Substrate installed.** DOT Deck does not install or operate Substrate; install it with [Substrate's own installer](https://github.com/agent-substrate/substrate). DOT Deck is tested against Substrate 1.0.1.
- **A kubeconfig on the deck's machine** that can reach the cluster. The deck uses it to read the cluster's certificate authority, to get a token for Substrate's control API, and to obtain the router identity described in [What the router identity reaches](#what-the-router-identity-reaches). The deck reads tokens, client certificates and `exec` credential plugins (the form cloud providers use). It refuses a kubeconfig that turns off certificate checks (`insecure-skip-tls-verify`), uses impersonation (`as`, `as-groups`), an `auth-provider`, or a username and password, and says which.
- **The two Substrate addresses the deck's machine can reach**: the control API and the router, each as `host:port`.
- **A container image** for the deck's agents to run in, pinned by digest (`registry.example.com/agent@sha256:…`), because Substrate runs an image only by its digest. To find an image's digest, run `docker buildx imagetools inspect <image>` or `crane digest <image>`. The image holds DOT Deck's own `dot-agent-deck` at `/usr/local/bin/dot-agent-deck`, at the same version as the deck, and the agent's CLI. Build it from `images/agent/Dockerfile` in a checkout of the deck's release tag, from the repository's root: `docker build -f images/agent/Dockerfile --build-arg DAD_VERSION=<the deck's version> -t <registry>/<name>:<tag> .`, then push it and use its digest. Without `DAD_VERSION`, the deck warns that Claude Code's hooks run another version.

**If you customize the image**, keep the directories on its `PATH`, and the programs in them, non-writable by the agent's user (uid 1000): the deck runs programs from them as root in the sandbox.

**Build a new image and set its digest each time you upgrade the deck**: an image built from another version of the deck can fail to start. An agent started from such an image goes from `Substrate · starting` to `Substrate · link lost` within about two minutes, and its pane's last line says why. An orchestration role also needs an image from this release or later to carry its commands to the deck: started from an older one, it goes to `Substrate · link lost` and its pane says to rebuild the agent image. The connection check does not look inside the image, so it does not catch either.

A deck's settings belong to its daemon and are stored on the deck's machine, in `substrate.toml` beside the daemon's `config.toml` (`~/.config/dot-agent-deck/substrate.toml` on Linux). A deck on another machine is configured the same way from any client attached to it, and its settings are kept on that machine. No setting holds a secret: each is an address, a path on the deck's machine, or a name.

## Connect a deck from the desktop app

1. Open **Settings** in the rail, then **Substrate**.
2. The section opens on the deck selected in the **Daemon** selector. When the app shows several decks (**All daemons**), choose one in **Deck**. Each deck has its own settings.
3. Press the pencil beside a setting, type its value, and press **Save** or `Enter`. **Cancel** or `Escape` leaves it as it was, until you press **Save**: from then until the deck answers, the edit cannot be cancelled, because the deck may already have saved it. An empty value clears the setting.
4. Press **Test connection** to run the [connection check](#the-connection-check).

A refused value stays in the field with the deck's reason under it, such as `size.memory was not saved: "lots" is not a size: give it as 4Gi, 512Mi, 20Gi or similar`, and nothing is saved. The setting being edited shows its description under the field.

By voice, say "open Substrate settings" or "test the Substrate connection" ([Voice Control](desktop/voice.md)). Values are typed, not spoken: an address, a path or an image reference is too easy to mishear.

## Connect a deck from the TUI

On the dashboard, press `,` to open **Substrate connection** (the `substrate_connection` key in [Keyboard Shortcuts](keyboard-shortcuts.md)); `?` lists it too. The form shows the settings of the deck the TUI is attached to, so `dot-agent-deck connect <name>` followed by `,` configures that remote deck.

| Key | Does |
| --- | --- |
| `Up` / `Down` (or `k` / `j`) | Select a setting |
| `Enter` | Edit the selected setting; `Enter` again saves it |
| `Ctrl+u` | Clear what you typed |
| Paste | Pastes the first line of the clipboard into the setting being edited |
| `Escape` | Cancel the edit (not once `Enter` has sent it: it waits for the deck's answer); with no edit open, close the form |
| `t` | Run the connection check |
| `PageUp` / `PageDown` | Scroll a long check, also while editing |

Choosing a setting, or opening its edit, scrolls it into view on a short terminal.

## Connect a deck from the CLI

These commands talk to the deck's running daemon and never start one:

```bash
dot-agent-deck substrate show                     # each setting and where its value comes from
dot-agent-deck substrate set router 10.0.0.5:30844
dot-agent-deck substrate set size.memory ""       # an empty value clears it
dot-agent-deck substrate test                     # the connection check
```

Each takes `--json`. The exit codes are 0 for done (for `test`, every piece passed), 1 for a refused value, a piece that failed, or a daemon that stopped answering, 2 when the daemon is too old for Substrate settings, and 3 when no daemon is reachable.

The Substrate settings are for a person: run from an agent's pane, `substrate show`, `substrate set` and `substrate test` are refused, as the deck's other client commands are, with the limits [Set by the deck](configuration-environment.md#set-by-the-deck) describes, such as a machine where the deck cannot tell which pane a connection comes from. Use them from the TUI, the desktop app, a terminal outside the deck, or a plain shell pane you opened yourself on the deck's machine (**Run in: Local**) ([Set by the deck](configuration-environment.md#set-by-the-deck)). A shell started with **Run in: Substrate** runs in the cluster as an agent's pane, where they are refused too.

## The settings

Every client shows where each value comes from: **set** (stored in the file), **default** (not stored; the deck's default applies), or **unset** (not stored, no default). A required setting that is unset is marked **required**.

| Setting | Required | Default | What it is |
| --- | --- | --- | --- |
| `control_api` | yes | — | The address (`host:port`, no `https://`) of Substrate's control API, as the deck's machine reaches it. |
| `router` | yes | — | The address (`host:port`) of Substrate's router, as the deck's machine reaches it. |
| `kubeconfig` | no | the daemon's `KUBECONFIG`, then `~/.kube/config` | The kubeconfig file on the deck's machine, as an absolute or `~/` path. |
| `context` | no | the kubeconfig's current context | The kubeconfig context to use. |
| `token_file` | no | a token minted through the kubeconfig for Substrate's `ate-client` service account (see [The control API token](#the-control-api-token)) | A file on the deck's machine holding a control API token with the editor role on the atespace. |
| `atespace` | no | `dot-agent-deck-<deck id>` | The atespace (Substrate's namespace for agents) that holds this deck's agents, one per deck. |
| `image` | yes | — | The container image an agent runs in by default, pinned by digest (`name@sha256:` and 64 hex digits; a tag before the `@` is allowed). A tag alone, such as `registry.example.com/agent:1`, is refused, and the refusal says how to find its digest. |
| `anthropic_key_secret`, `openai_key_secret`, `git_token_secret`, `git_hosts` | no | — | The Kubernetes Secrets an agent's model and git credentials come from, and the git hosts: [Credentials and Network for Agents in Substrate](substrate-credentials.md). |
| `network.allow`, `network.defaults` | no | — | The sites every agent may reach: [What an agent can reach](substrate-credentials.md#what-an-agent-can-reach). |
| `checkout.max_bundle`, `checkout.import_memory` | no | `256Mi`, `2Gi` | [The size and memory limits](substrate-work.md#the-size-limit) of a project's work. |
| `size.cpu` | no | `2` | Each agent's CPU by default, in cores (`2`) or millicores (`500m`). |
| `size.memory` | no | `4Gi` | Each agent's memory by default. |
| `size.disk` | no | `20Gi` | Not applied yet: Substrate 1.0.1 cannot size an agent's durable disk, so each agent gets the cluster's default disk whatever this says. The connection check says so when it is set. |
| `sleep_after` | no | `5m` | How long an idle agent waits, with nobody viewing it and no work queued for it, before the deck puts it to sleep: `90s`, `5m`, `1h` and so on, at least `1m`, or `off` to keep agents awake (see [Sleeping agents](#sleeping-agents)). |

`kubeconfig`, `context` and `token_file` show "decided when connecting" when unset, because the deck works them out when it connects.

When `kubeconfig` is unset and the daemon's `KUBECONFIG` names several files, the deck merges them as `kubectl` does: a file that does not exist is skipped, the first file to set a current context sets it, and the first file to name a context, cluster or user supplies it. The check's Kubeconfig line names every file it merged. The kubeconfig, the files it names and the `token_file` must be regular files; a pipe or a device given as one of them fails the check rather than being read.

## The connection check

The check runs on the deck's machine and reports each piece on its own line, in the same words in every client. It changes no setting and starts no agent. It stops after about 100 seconds: a piece still running then fails and says so, and the pieces after it are skipped. The desktop app, the TUI and the CLI wait up to two minutes for it.

Reading or saving a setting waits up to 15 seconds. When a change could not be sent to the deck at all, the desktop app, the TUI and the CLI say it was not saved, and the desktop app and the TUI keep your edit open so you can save it again. When it was sent and no answer came back, they say the change was not confirmed, since it may or may not have been saved. The desktop app and the TUI then close the edit and read the settings again, so the form shows what the deck has stored; if that reading fails too, they show both messages. The CLI asks you to run `dot-agent-deck substrate show`.

In the cluster, the check gets a short-lived control API token for `ate-client` (unless `token_file` is set), and it creates a certificate request for the router identity and deletes it again. If that delete fails, or the check cannot confirm the request is gone before it stops, the Router identity line fails and names the request, with the command to delete it.

```text
[ok  ] Settings: Every required setting is set.
[FAIL] Cluster: …
       → what to do
[skip] Router: Not checked: the cluster did not answer.
[note] Router identity's reach: …
The deck cannot use Substrate yet: fix what failed above, then test again.
```

`[ok  ]` passed, `[FAIL]` failed and is followed by what to do, `[skip]` was not checked because something it needs failed first, and `[note]` is information. The last line says "The deck can reach Substrate." once every piece passes.

| Piece | Passes when | When it fails |
| --- | --- | --- |
| Settings | `control_api`, `router` and `image` are set, and every stored value is valid | Set each missing one. |
| Kubeconfig | the kubeconfig is readable and its selected context is one the deck can use | Set `kubeconfig` to a file on the deck's machine, or `context` to another context. |
| Cluster | the cluster's API server answers with those credentials | Check the cluster is running and reachable from the deck's machine; renew expired credentials. |
| Control API | Substrate's control API answers over verified TLS with the deck's token | Check `control_api` and that Substrate is installed; the kubeconfig's user needs to read the cluster's certificate bundles and, without `token_file`, to mint the `ate-client` token. |
| Atespace | the deck's atespace exists and the deck can create and manage agents in it | Ask the cluster's Substrate admin to create the atespace (`kubectl ate create atespace <name>`) and grant the deck's identity the editor role on it, or set `atespace` to one you can use. |
| Router identity | the cluster issues the deck its router certificate | The kubeconfig's user needs to create, read and delete pod certificate requests in `ate-system`, and the Substrate install must allow clients outside the cluster. |
| Router | the router accepts the deck's identity: it answers the check's test request the way Substrate's router does once it has accepted it. A pass proves the deck's identity and its route to the router, not that any agent is reachable. | Check `router` (the router's CONNECT-TLS listener) and that the deck's machine can reach it; the Substrate install must allow the deck's identity. Any other answer, such as a server error, fails this line and names what the router said. |
| Credentials | the deck's atespace may use Secrets in the namespace of each credential Secret you named. The line also says which agents each Secret serves, and is a `[note]` when none is named or the deck cannot read the cluster's grant. | Ask the cluster's admin to grant the atespace that namespace ([Put a key in the cluster](substrate-credentials.md#put-a-key-in-the-cluster)). |

A failing piece names its own fix in the check's output, and that line is the one to follow. Two lines are always a `[note]`: Router identity's reach (below), and Snapshots, which says what a sleeping agent's snapshot holds ([who can read it](substrate-credentials.md#what-a-sleeping-agents-snapshot-holds-and-who-can-read-it)).

## Run an agent in Substrate

Once a deck's Substrate settings are complete (run the connection check to make sure they work), its **New agent** form offers **Run in**, with **Local** (the deck's own machine, the default) and **Substrate**. Choose **Substrate** and start the agent as usual: the deck creates a sandbox for it in the deck's atespace, from the `image` setting and at the `size.cpu` and `size.memory` settings, and the agent works in it while you type to it, read it and stop it from its pane as you would a local agent.

- **Desktop app:** in **New agent**, press **Substrate** in the **Run in** row, then **Start**. By voice, say "run it in Substrate" (or "run it locally") while the form is open.
- **TUI:** in the New agent form (`Ctrl+n`), `Tab` to the **Run in** row and press `Right` or `Left` to switch between **Local** and **Substrate**, then `Enter`.

The **Run in** row shows only when the deck's settings are complete and its daemon is current and runs on Linux or macOS, and only with **Mode** at **No mode**: an authoring mode always runs on the deck's machine, and an orchestration's roles run where its configuration says (next section). A scheduled agent's form has no **Run in** row.

## Run an orchestration role in Substrate

To run a role of an orchestration in Substrate, add `runs_in = "substrate"` to that role in the project's `.dot-agent-deck.toml`. Roles without it run on the deck's machine, so one team can mix local and Substrate roles, and any role can run in Substrate, the orchestrator included:

```toml
[[orchestrations.roles]]
name = "coder"
command = "claude"
runs_in = "substrate"
```

The role then starts in Substrate whenever it starts: when you open the orchestration from either client, when it is dispatched, and with `pane spawn` or `pane restart`. It works in the team as a local role does: it receives tasks through `delegate`, reports with `work-done`, gets mail and the doorbell as the next sections describe, and, when it is the orchestrator, delegates to the other roles wherever they run. It carries the same badge as any agent in Substrate (below), and keeps it when a fresh agent replaces it; the team's local roles carry none.

**A restarted role keeps its sandbox.** When a `clear = true` worker gets a fresh agent for its next task, or you run `pane restart`, the new agent starts in the same sandbox, so files it wrote there are still there. So is anything else the previous agent left behind, in its work folder or its home folder, including any program it started that outlived it: a restart is not a clean start. For a clean one, stop the agent, which deletes its sandbox, and start the role again, for example with `pane spawn`.

If the deck's Substrate settings are not complete, the role does not start and the deck says why, naming `runs_in`; it does not start on the deck's machine instead. The role does not start either when the deck cannot read the orchestration's config as it starts the role, when that config no longer has the orchestration or the role, or when the role's `runs_in` changed after you opened the orchestration: open it again. A daemon too old to run roles in Substrate is covered in [When the daemon is too old](#when-the-daemon-is-too-old). This also covers a `clear = true` role restarted by `delegate`: if Substrate cannot start it, `delegate` fails with that reason, the task is not delivered, and the role's current agent keeps running. Changing a role's `runs_in` to `"substrate"` asks for the orchestration's [approval](project-trust.md) again. [Running a role in Substrate](orchestration-config.md#running-a-role-in-substrate) has the key's reference.

The agent's card and its pane carry a badge that says where it runs: in the TUI, on its dashboard card and its pane's border; in the desktop app, on its row in the dashboard's Table view, its card in the Cards view, and its pane. On a card too narrow for the badge beside the agent's name and status, the badge moves to a line of its own in the card when the card has one to spare. On a card with no line to spare, such as the TUI's most compact cards, the agent's name is shortened first, and the badge is shortened only when the card cannot hold it even then. An orchestration role that has ended keeps its badge where it shows as `Exited`, on its card and its pane's border in the TUI and on its row, card and pane in the desktop app: `Substrate · link lost` when it ended because the deck lost its connection to the sandbox, plain `Substrate` when it ended any other way.

| Badge | Means |
| --- | --- |
| `Substrate · starting` | The deck is creating the agent's sandbox and waiting for it to come up. The first agent from a new image or size takes longest, up to a few minutes; later ones start faster. |
| `Substrate` | The agent is running in Substrate and the deck is connected to it. |
| `Substrate · reconnecting` | The deck lost its connection to the sandbox and is reconnecting. The agent keeps working; what you type waits and is delivered once, and its output arrives when the connection is back. If the deck was away long enough for the agent to write a lot, the pane says that part of the output was cut. |
| `Substrate · asleep` | The agent is idle and asleep, freeing the cluster (see [Sleeping agents](#sleeping-agents)). Opening its pane, typing to it or sending it mail wakes it. |
| `Substrate · waking` | The deck is waking the agent. What you type waits and is delivered once it is awake. |
| `Substrate · wake failed` | The deck could not wake the agent; the pane's last line says why, for example that the cluster has no room for it. Type in the pane to try again. Mail for it tries again on its own, after 30 seconds and then less often, down to once every five minutes. |
| `Substrate · blocked` | The agent tried to reach a site it may not reach; its card says which ([When an agent is blocked](substrate-credentials.md#when-an-agent-is-blocked)). |
| `Substrate · link lost` | The deck cannot reach the agent again, for example because its sandbox restarted, or because the sandbox never answered in the two minutes after it was created. The agent ends, the deck deletes the sandbox, and the pane's last line says why; an orchestration role's `Exited` card or row keeps this badge and shows that line. Start a new agent to carry on. |

**An agent's keys stay in the cluster, not on the deck, and it reaches only the sites it is allowed.** Put each key in a Kubernetes Secret and name it in the deck's settings; the agent gets a placeholder, and Substrate's gateway puts the real key on its requests. A site it may not reach shows on its card as `Blocked: <site>`, with the badge `Substrate · blocked`, and you can allow it from there. [Credentials and Network for Agents in Substrate](substrate-credentials.md) has the steps. Claude Code's card shows its status as a local agent's does.

**Mail reaches an agent in Substrate as it reaches a local one.** Claude Code's waiter wakes the agent when mail arrives, `dot-agent-deck inbox fetch` returns it, and the deck records whether each message reached the agent. A message the agent received is not delivered again after the connection to the sandbox drops and comes back. If the deck cannot set up the waiter, `dot-agent-deck inbox wait` fails with an error that says why, and the mail waits for `dot-agent-deck inbox fetch`.

A long message fetched with `dot-agent-deck inbox fetch` arrives whole. One too long for the waiter arrives shortened, with a line saying how much was left out, and the deck sends the sandbox a copy of the whole message to keep in the agent's home folder there (`~/.dot-agent-deck/inbox-message-<id>.md`). The deck waits a few seconds at most for the sandbox to say it wrote that copy, and the waiter's hand-over then names the copy. If the sandbox does not answer in time, the hand-over names no copy and says how much was left out; the copy is not sent again, and a later hand-over of the same message names it once the sandbox says it wrote it. If the sandbox could not write the copy, the hand-over names no copy either, and the deck sends the copy again with the next hand-over of that message. Either way, `dot-agent-deck inbox fetch` still returns the whole message.

The sandbox keeps the newest 64 such copies. A copy is the agent's own file, so the agent can change it as it can any file in its home folder; `dot-agent-deck inbox fetch` returns the message as the deck sent it. A message too big for the deck to send that copy, or one that arrives while the connection to the sandbox has no room for it, arrives shortened, with a line saying how much was left out instead. Neither form names a path on the deck's machine.

**The doorbell rings an agent in Substrate as it rings a local one.** An idle agent with no waiter running gets the doorbell, the one-line notice the deck types into its pane, when the deck has just checked from the sandbox that the agent shows an empty, ready prompt and its terminal takes keystrokes without echoing them. When the connection to the sandbox is down or slow to answer, the deck does not type, and the mail stays queued until it can check again. If the connection drops while the doorbell is being typed, the deck does not type it a second time and does not count the message as delivered; it stays queued. Once you type in the agent's pane yourself, the deck cannot check its input box from the sandbox, so it stops ringing and the message waits until the agent runs `dot-agent-deck inbox fetch` or you send it a prompt ([Message delivery](orchestration-delivery.md)).

## Sleeping agents

An idle agent in Substrate goes to sleep after a while, so it holds no CPU or memory in the cluster while nobody needs it, and wakes up where it left off when somebody does. Its card and pane read `Substrate · asleep`, as does the `PLACE` column of `dot-agent-deck daemon status`, and nothing else changes: its conversation, files and running state are all there when it wakes. Only agents in Substrate sleep: an agent on this machine or over SSH never does.

The deck puts an agent to sleep once all of these have held for the `sleep_after` delay (five minutes unless you change it):

- Its status is **Idle** or **Needs input**. An agent that is working, waiting on a command, **Blocked** or in **Error** stays awake.
- No client shows its pane. In the TUI that is a pane on screen in the active tab; in the desktop app, an open pane. A pane you have left but that is still attached does not count, and neither does its card on the dashboard. A `dot-agent-deck pane attach` counts as viewing it while it is open.
- No mail or typed message is waiting for it, and none of its own `dot-agent-deck` commands is still running.
- Nothing it started is still running: a command Claude Code started that is still going, such as a dev server or a test run, keeps it awake until that command ends.

**What wakes it:** opening its pane, typing in it, mail or a delegated task sent to it, a deck schedule that sends it a prompt, and restarting its pane. Waking usually takes a few seconds; the card reads `Substrate · waking` meanwhile, and what you type or send is delivered once it is awake. Stopping a sleeping agent, or closing its pane, deletes its sandbox without waking it.

**Change the delay or turn it off** with the `sleep_after` setting, from the deck's Substrate settings in either client (desktop app: **Settings**, **Substrate**; by voice, say "let agents sleep after ten minutes" or "keep agents awake"; TUI: the Substrate settings form) or with `dot-agent-deck substrate set sleep_after 10m` (`off` to keep agents awake, empty to go back to five minutes). The deck checks every 15 seconds, so a new value applies within 15 seconds.

A sleeping agent is kept as a snapshot in the cluster; what it holds and who can read it is in [Credentials and Network for Agents in Substrate](substrate-credentials.md#what-a-sleeping-agents-snapshot-holds-and-who-can-read-it).

**An agent's own timer does not wake it.** An agent that waits on a timer of its own, such as Claude Code's `/loop`, pauses with it while it sleeps, and carries on only when something above wakes it. Use a deck schedule, which sends it mail, for work that has to happen on time, or set `sleep_after` to `off`.

**An older TUI or desktop app keeps agents awake.** A client from before this release cannot tell the deck which panes it shows, so every agent it is attached to counts as viewed and does not sleep. Update the client to let them sleep.

**What happens to the agent when a client or the deck goes away:**

- Closing the desktop app or the TUI, or detaching from the deck, leaves the agent running; attach again to find it.
- Stopping the agent, or closing its pane, deletes its sandbox, once its work on your project is saved ([Work on a Project in Agent Substrate](substrate-work.md)).
- Stopping or restarting the deck's daemon stops its Substrate agents and deletes their sandboxes, and they are not brought back when the daemon starts again, as a local agent's session is. The daemon waits a few seconds for the deletes; a sandbox it could not delete in that time, or every sandbox of a daemon that was killed rather than stopped, stays in the cluster: list them with `kubectl ate get actors -a <atespace>` and delete them with `kubectl ate delete actor <name> -a <atespace>`.

**What does not work in Substrate yet:**

- `dispatch --dir`, `dispatch --list-targets --dir`, `schedule list` and adding, changing or removing schedules, from an agent in Substrate: each names files on the deck's machine, and is refused. `dispatch` without `--dir` works, and starts the unit from the project the deck started the agent for, on the deck's machine. The agent's other `dot-agent-deck` commands reach the deck while its connection to the deck is up, and `daemon stop` asks you first, as it does for any agent. A `delegate` or `dispatch` sent while that connection is down fails instead of reporting success; it may still arrive once the connection is back, so check before sending it again.
- Status for agents other than Claude Code: Codex and OpenCode get their API keys ([Credentials and Network for Agents in Substrate](substrate-credentials.md)), but the deck does not set them up to report their status yet, and another agent gets neither.

## The control API token

Without `token_file`, the deck gets its control API token through the kubeconfig, for Substrate's shared `ate-client` service account. In Substrate's default install that account is a bootstrap owner of the whole Substrate install, which is far more than the editor role on this deck's atespace; the check's Control API line says so when it uses that token. To give the deck less, have the cluster's Substrate admin issue a token with the editor role on the deck's atespace only, save it in a file on the deck's machine, and run `dot-agent-deck substrate set token_file <path>`. The router identity's reach (next section) is separate, and a narrower token does not narrow it.

## What the kubeconfig's exec plugin can do

When the kubeconfig's user has an `exec` credential plugin, the deck's daemon runs that program to get a token, as `kubectl` does: a relative path is read from the kubeconfig's own folder, and a bare name is looked up on `PATH`. The program runs as you, with the daemon's environment and the variables the kubeconfig gives it, so choose a kubeconfig whose plugin you trust. When it fails, the check says it failed and with which exit code, and does not show what it printed; run it yourself to see why.

## What the router identity reaches

To reach agents through Substrate's router, the deck obtains a router identity from the cluster (`spiffe://cluster.local/ns/ate-system/sa/atenet-client`). Substrate's router checks that identity, not the atespace, so it **reaches every agent in the cluster, in every atespace**, not only this deck's. Anyone who can use the deck's kubeconfig can obtain the same identity. The check states this on every run as its `[note]` line. Give the deck a kubeconfig only on a cluster where that reach is acceptable.

## When the daemon is too old

A deck whose daemon predates these settings cannot store them. The desktop app and the TUI say "This deck's daemon is too old for Substrate", and the CLI exits with code 2. Restart the daemon on the current version (`dot-agent-deck daemon restart`, or **Upgrade** on a remote deck in the desktop app; see [Upgrading](upgrading.md)), then open the form again.

A daemon from before roles could run in Substrate ignores `runs_in`, and would start such a role on the deck's machine. On such a daemon the TUI refuses to open an orchestration with a role with `runs_in = "substrate"`, saying "this deck's daemon is too old to run roles in Substrate; upgrade it", and starts none of its roles. The desktop app shows the same words and starts nothing for any orchestration on a daemon that can run agents in Substrate but not roles.

On a daemon from before Substrate, the desktop app does not warn you: an orchestration with a role in Substrate opens, and every role starts on the deck's own machine. Before you open such an orchestration from the desktop app, check that the deck's daemon is up to date: if the deck's Substrate settings form says "This deck's daemon is too old for Substrate", upgrade the daemon first (`dot-agent-deck daemon restart` for a deck on your machine, **Upgrade** for a remote deck).
