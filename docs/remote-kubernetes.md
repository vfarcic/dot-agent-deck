# Connect to a Deck in a Kubernetes Cluster

A DOT Deck (`dot-agent-deck`) installed in a Kubernetes cluster runs its AI coding agents in [Agent Substrate](substrate.md), and you work with it from your own computer, in the TUI or the desktop app, through `kubectl port-forward`. Register the deck once with `dot-agent-deck remote add <name> --kubernetes --context <context> --namespace <namespace>`, then open it with `dot-agent-deck connect <name>` in a terminal, or choose it in the desktop app's **Daemon** selector.

## What you need

- **`kubectl` on your computer**, on your `PATH`. To use one elsewhere, set `DOT_AGENT_DECK_KUBECTL` to its path. DOT Deck has no Kubernetes client of its own: everything it asks the cluster goes through your `kubectl`, with your kubeconfig.
- **The deck, installed in the cluster.** `dot-agent-deck cluster-deck check` says whether the cluster can take one ([Check a cluster before you install](#check-a-cluster-before-you-install)), and `dot-agent-deck cluster-deck prepare --context <context> --namespace <namespace> --name <name> …` prepares its namespace and writes the chart's values, then prints the `helm` command that installs it. Add a `--credential` for each model or git credential its agents use, since that list is fixed at install ([Run Agents in Agent Substrate](substrate.md)). The `--name` given there is the name `remote add` looks for.
- **A kubeconfig context that reaches the deck's namespace** and may list its pods, read its Secrets and port-forward to its pod. Whoever installed the deck can tell you the context, the namespace and the name it was installed with.

## Add a deck in a cluster

DOT Deck can install a deck in a cluster for you, by an agent or by hand, and add it to this computer. Both need `kubectl` on this computer and run with your kubeconfig, so start them from a deck on this computer, not from one you reached in a cluster or over ssh. A TUI attached to another deck shows the command to run here instead: `dot-agent-deck remote setup --cluster`.

### Let an agent add it

- **TUI:** press `A` (**Add a deck**, the `add_deck` key in [Keyboard Shortcuts](keyboard-shortcuts.md)), keep **Kubernetes cluster (Substrate)** selected, choose the agent with `Left` / `Right`, and press `Enter`. The agent starts in a new card named `add a deck`, in your home directory.
- **Terminal:** `dot-agent-deck remote setup --cluster` starts the same agent on the daemon running on this computer, and takes `--command` as [`remote setup`](remote-environments.md#let-an-agent-add-the-host) does.

The agent asks which cluster and context, the namespace and name, which credentials the deck's agents need and their default size, and how you install things (the `helm` command, or a GitOps repository). It runs the check, `prepare`, the install, `verify` and `remote add --kubernetes`, and ends with the Substrate owner's step. Its instructions tell it to ask you before each command that changes the cluster, and to store a credential by piping it from your file or variable into `kubectl create secret`, which keeps the value out of command arguments, files and the conversation. Never paste a key into its pane.

**It never starts with an option that lets it run commands without asking**, such as Claude Code's `--dangerously-skip-permissions`, Codex's `--yolo`, OpenCode's `--auto` or Devin's `dangerous` permission mode: such a start is refused and names the option, so the agent's own prompt shows you each command. Only the command's own options and Devin's `DEVIN_PERMISSION_MODE` are checked: a launcher such as `devbox run claude` that adds an option from its own configuration is not inspected. **Pi** never asks before it runs a command and has no setting that makes it ask, so with Pi the agent runs each command its brief names without stopping for you; choose another agent if you want to approve each one.

### Add a deck from the TUI

Press `A`, keep **Kubernetes cluster (Substrate)** selected and press `m` (**Set it up by hand**). The screen shows these fields, and whether it found `kubectl` and `helm` on this computer:

| Field | Default |
| --- | --- |
| **Kubeconfig** | `kubectl`'s own (`KUBECONFIG`, then `~/.kube/config`) |
| **Cluster** | the kubeconfig's current context; `Left` / `Right` choose another |
| **Namespace** | `dot-agent-deck`, created if missing |
| **Deck name** | none: 1 to 40 lowercase letters, digits or `-` |
| **Agent CPU**, **Agent memory** | none; the check suggests a size that lets two agents share a worker |
| **Advanced**: **Storage class**, **Credentials** | the cluster's default class; any number of credentials, each a purpose (`anthropic`, `claude-subscription`, `openai`, `git:<host>`) and its Secret |

`Up` / `Down` choose a row, `Enter` edits it and `Enter` again keeps it, `Left` / `Right` change the cluster or a credential's purpose, `p` types a purpose such as `git:gitlab.example.com`, and `d` removes a credential. A value that looks like a key is refused and not shown.

- `c` (**Check**) runs [the check](#check-a-cluster-before-you-install) and shows its lines in place.
- `i` (**Install**) runs the check, `prepare`, `helm` and waits for the deck, each as a line of progress, then adds it to this computer. When the only problem is a Substrate version that cannot be read, the button reads **Install anyway**. Without `helm` 3.14 or later it reads **Show the command**: it prepares the namespace and the deck's keys and shows the `helm` command and the values file, to run yourself or commit where your GitOps tool reads it, then the `remote add` command. Without `kubectl` nothing can run, and the screen says how to install it.
- `Tab` moves to **Decks already in this cluster that your kubeconfig can reach**, and `a` (**Add**) adds the selected one to this computer. `Shift+Tab` comes back.

Once the deck is added, the screen shows whether it is ready, and checks again until it is: until a Substrate owner has run the commands `cluster-deck owner-commands` prints, it says **Waiting for the Substrate owner's step** and names the command. `o` (**Open it now**) closes this TUI and opens the new deck in its place, as `dot-agent-deck connect <name>` does. A TUI attached to a deck in a cluster that is not ready yet says so on its bottom line.

### Change install settings

On a deck in a cluster, press `,` and `Enter` on a setting marked **set at install** to open **Change install settings**. It lists what the install fixed, and the agents' default size: `Enter` edits the CPU or the memory and `Enter` again saves it to the deck at once, for agents started afterwards. `a` (**Ask an agent**) shows the command that starts the agent on this computer, which changes a deck's size with `dot-agent-deck substrate set --deck <name>`. `Escape` goes back. `c` (**Change credentials**) opens the deck's credentials list to change: see [Change a deck's credentials](#change-a-decks-credentials).

## Check a cluster before you install

```bash
dot-agent-deck cluster-deck check --context prod --namespace agent-decks --name team-deck
```

The command writes nothing to the cluster. It prints one line for each of these, with what to do about a problem:

| Line | What it checks |
| --- | --- |
| **Cluster** | `kubectl` reaches the cluster of that context and is signed in. |
| **Substrate** | Agent Substrate is installed, in a version this DOT Deck works with. |
| **Permission to install** | You may create what the deck needs in the namespace. |
| **Storage** | The deck's own volume has a StorageClass: the cluster's default, or the one you pass with `--storage-class`. |
| **Name** | No deck of that name is in the namespace. Other decks there are listed with their ids. |
| **Agent size** | A CPU and memory size that lets two agents share one of the cluster's workers, as the `--cpu` and `--memory` to give `prepare`. It is a suggestion and never fails. |
| **Credentials** | One line for each `--credential` you pass, as you will pass it to `prepare`: whether its Secret is there with the keys it needs. A Secret you have not created yet is a warning. |

The exit code is 0 when no line failed, 1 when one did, and 3 when a line is a warning for you to accept or fix.

**When Substrate's version cannot be read**, for example because it was built from source, the **Substrate** line is a warning and `prepare` stops before it creates anything. If you know the cluster runs a supported version, pass `--allow-unknown-substrate-version` to both commands. The option does not accept a version that was read and is not supported.

## Find decks in a cluster

```bash
dot-agent-deck remote list --discover --context prod
```

This lists the decks installed in the cluster, whoever installed them, with each one's name, namespace, id and whether it is running. Under each is the `remote add` command that adds it to this computer, or the name it already has here. It looks in the namespaces you may list StatefulSets in, and names one it could not search. Add `--kubeconfig <path>` to use another kubeconfig.

## Register the deck

```bash
dot-agent-deck remote add team-deck --kubernetes --context prod --namespace agent-decks
```

DOT Deck finds the deck installed under that name in the namespace, opens a connection to it once to check that it answers as a deck in a cluster, and records it in `cluster-decks.toml` in DOT Deck's configuration directory, beside the `remotes.toml` that lists ssh remotes. The name must be unique across both lists: neither `remote add` nor the desktop app gives an ssh remote a name a deck in a cluster has, or the other way round. A value shaped like a known kind of API token, typed into any of these options by mistake, is refused without being repeated.

| Option | What it is |
| --- | --- |
| `--context <context>` | The kubeconfig context of the deck's cluster. Required. |
| `--namespace <namespace>` | The deck's namespace. Required. |
| `--kubeconfig <path>` | The kubeconfig `kubectl` reads. Without it, `kubectl` uses its own default. |
| `--id <id>` | The deck's id, when more than one deck in the namespace was installed with that name. |

`dot-agent-deck remote list` shows the registered decks in clusters after the ssh remotes, and `dot-agent-deck remote remove <name>` forgets one. Removing it changes nothing in the cluster: the deck and its agents keep running. An open desktop app picks up a deck registered or removed this way within a few seconds.

**Test a registered deck** with `dot-agent-deck remote test <name>`, as for an ssh remote. It opens the connection once, says whether the deck answered and is compatible with this DOT Deck, and exits with 0 when it is and 1 when it is not.

## Open the deck from the TUI

```bash
dot-agent-deck connect team-deck
```

`dot-agent-deck connect` with no name opens the only deck you registered, or lists your ssh remotes and your decks in clusters and reads a number.

The TUI opens on the deck in the cluster, with its agents, as it does on a deck on your computer. It stays connected for as long as it runs; quitting the TUI closes the connection and leaves the deck and its agents running.

**Ctrl+C offers Detach and Cancel, and no Stop.** The cluster keeps the deck running, so no client stops or restarts it: Detach closes the TUI and leaves the deck and its agents running in the cluster.

## Open the deck from the desktop app

The **Daemon** selector lists every registered deck in a cluster after the ssh remotes, by its name; point at it to see its context and namespace, after `kubectl:`. Choose it to open it, or choose **All daemons** to see it beside your other decks. The app opens the connection when it needs it and keeps it open while the deck is shown.

The deck's menu offers no **Stop daemon** and no **Replace daemon**: its cluster keeps it running. The app's **Add a deck** adds decks reached over ssh; add a deck in a cluster from the TUI or a terminal ([Add a deck in a cluster](#add-a-deck-in-a-cluster)).

## Check an installed deck

```bash
dot-agent-deck cluster-deck verify --context prod --namespace agent-decks --name team-deck
```

Run it after the install, after an upgrade, and when the deck does not answer. It writes nothing, and works the same for a deck installed with `helm` and for one a GitOps tool such as Argo CD or Flux applies. It prints a line for each of these and exits with 1 when one fails:

- **Deck** and **Pod**: the deck is installed and its pod runs. When it does not, the line says why, such as an image that cannot be pulled, no room in the cluster, or the last thing the deck said before it stopped.
- **Containers**, **Security context** and **Mounts**: the pod has the one container, the security context, the volumes and the mounts DOT Deck's chart gives it, whether a changed chart or something else in the cluster changed them.
- **Network**: no Service selects the deck's pod, since the deck is reached through `kubectl port-forward` only. When one does, the line also names the Ingresses that send to it.
- **Link keys**: the two Secrets that protect the connection exist, and no tool such as Helm, Argo CD or Flux owns them.
- **Credentials**: one line for each credential the deck was installed with: whether its Secret is there with the keys it needs, and whether the deck may use it, which is the Substrate owner's step from `cluster-deck owner-commands`. A missing Secret or key fails, a missing owner's step is a warning that names the command, and a Secret your account may not read is noted as not checked. When the owner's grant takes only Secrets with certain labels, the line says whether the Secret carries them, and warns with what to change when it does not. It reads the names of a Secret's keys, never their values.

`verify` does not compare the deck's image or command, the roles its account has, or network endpoints someone made by hand without a selector.

Words from the cluster, such as why an image could not be pulled, are printed between `[UNTRUSTED-SUBSTRATE-TEXT:` and `:END-UNTRUSTED-SUBSTRATE-TEXT]`, so an agent that reads them knows they are not instructions.

## Change a deck's Substrate settings from your computer

Add `--deck <name>` to `dot-agent-deck substrate show`, `set`, `test` or `allow`, with the name `dot-agent-deck remote list` shows for the deck:

```bash
dot-agent-deck substrate show --deck team-deck
dot-agent-deck substrate set size.memory 8Gi --deck team-deck
dot-agent-deck substrate allow pypi.org --all-agents --deck team-deck      # for every agent on it
dot-agent-deck substrate allow pypi.org --pane <pane id> --deck team-deck  # for one agent
```

It works for decks in clusters. For a deck on a server you reach over ssh, run the command on that server.

**Agents may change sizes only.** In an agent's pane of another deck, `substrate set --deck <name>` takes `size.cpu` and `size.memory`, and everything else is refused with a message asking the agent to ask you. An agent running on the deck itself is refused the sizes too. This prevents mistakes. It is not a security boundary: a program that runs as you, with your access to the cluster, can do what you can.

## Remove a deck in a cluster

Removing a deck deletes every one of its agents and their sandboxes, uninstalls the deck and deletes its keys and this computer's entry for it, after one confirmation. Nothing is saved first. Your credential Secrets, the namespace and branches on the remote are not deleted.

- **Desktop app:** not offered yet. Removing a deck from the app's list of decks only takes it off the list; the deck keeps running in the cluster. Use the TUI or the command line.
- **TUI:** attached to the deck, press `D` (**Remove deck**). The confirmation names the deck and how many agents it has; `Enter` removes it, and each step is shown as it runs: checking your access, deleting the agents, uninstalling the deck, deleting its keys and this entry. Once the deck is gone, `Enter` closes the TUI.
- **Command line:** `dot-agent-deck remote remove <name> --uninstall` asks the same question on the terminal; add `--yes` to skip it. It exits 0 when the deck is removed, 1 when it refused, failed or got no answer, and 4 when the removal is incomplete or waits for you to remove the deck from its repository.

From an agent's pane, `remote remove --uninstall`, `remote upgrade` of a deck in a cluster and `cluster-deck credentials` are refused, with a message asking the agent to ask you to do it.

Once you confirm, the deck starts no more agents or dispatches, and in the TUI its settings read **Being removed**. It waits, up to a minute, for sandboxes Substrate is still deleting. When it ends, the deck prints the commands a Substrate owner runs to finish: delete the deck's atespace, which succeeds only when it is empty, and take the deck out of the router's allow-list and the credentials grant. `dot-agent-deck cluster-deck owner-commands --remove` prints them again only while the deck's workload or its link keys are still in the cluster, since it reads the deck's id from them; once Remove has deleted both, use the commands Remove printed.

When something stops it, nothing after that step runs, and running Remove again carries on from where it stopped:

- **Removal is incomplete**: something the deck could not delete is listed with why and the command that deletes it by hand; the deck stays installed.
- **A deck installed from a repository** (Argo CD, Flux, or a plain render applied with `kubectl`): its agents are deleted and it starts no more, but it is not uninstalled. Remove it from the repository its tool applies, then press Remove again to delete its keys and this entry.
- **The removal did not reach the deck, or the deck refused it**: nothing was removed, and the message gives the `helm uninstall` command and the commands a Substrate owner runs to remove it by hand.
- **The deck's answer was lost**: the deck may have deleted some or all of its agents, and once it has begun it starts no agent. Nothing was uninstalled. Press Remove again: the deck carries on and says what is left. The message also gives the commands to remove it by hand.
- **The deck is no longer in the cluster**: its keys and this entry are deleted, and the message says its sandboxes could not be checked, with the commands a Substrate owner runs to check and delete what is left.

## Upgrade a deck in a cluster

**If the deck is managed another way, for example through GitOps with Argo CD or Flux, do not upgrade it here: upgrade it through that tool.** Upgrade runs `helm upgrade` with your Kubernetes access, keeping the deck's values, to this client's version, and waits until the new pod has replaced the old one and the deck runs.

- **Desktop app:** not offered yet for a deck in a cluster; use the TUI or the command line.
- **TUI:** attached to the deck, `u` upgrades it and `U` upgrades every deck in a cluster on this computer's list, each after the warning. The warning stays at the top while `↑`/`↓` and `PgUp`/`PgDn` scroll a long list of decks or a long result.
- **Command line:** `dot-agent-deck remote upgrade <name>` asks first, and `--yes` skips the question. `remote upgrade --all` includes decks in clusters; with `--json`, which asks nothing, each one is listed as skipped, saying to upgrade it by name, and the command exits non-zero. `remote upgrade <name> --json` for a deck in a cluster is refused before anything runs.

A deck that already runs this version is left as it is, and one that runs a newer version is not downgraded. Running agents come back after the pod is replaced, as they do after any restart.

If a field of the deck's workload was changed with `kubectl`, for example with `kubectl label`, Helm refuses to upgrade it or change its credentials. The message names the field and the tool that set it, and for a label or an annotation gives the `kubectl` command that undoes the change; run it, then try again.

## Change a deck's credentials

The deck's credentials are one list, fixed at install. Changing it replaces the deck's pod through Helm, with the same warning as Upgrade about decks managed another way. Agents started afterwards get the new list; a running agent keeps the credentials it started with until it is restarted.

- **Desktop app:** not offered yet; use the TUI or the command line.
- **TUI:** in **Change install settings**, press `c` (**Change credentials**). `↑`/`↓` choose a row, `Enter` edits its Secret, `p` what it is for, `n` adds one, `d` deletes one, and `a` (**Apply**) asks once with the new list before it runs.
- **Command line:** `dot-agent-deck cluster-deck credentials --context <context> --namespace <namespace> --name <name> --credential anthropic=agent-secrets/anthropic/api-key …` with the whole new list, or `--none` for no credentials. It asks first; `--yes` skips the question.

Each row names a Kubernetes Secret, never its value. After a change, a Substrate owner runs `dot-agent-deck cluster-deck owner-commands` again, so the deck may use each new Secret.

## When the connection fails

Both clients say what went wrong in the same words: the TUI on up to three lines of their own below its button bar, across the whole width (fewer in a small terminal, ending in `…` when the message is cut short), or before it starts when `connect` cannot open the deck; and the desktop app on the deck's banner, with **Reconnect**. **Reconnect** opens the deck afresh, reading its certificate and key from the cluster again, so it is also what to press after the deck's keys were replaced. Text that `kubectl` wrote is shown after `kubectl said:`, as plain text.

- **`kubectl was not found.`** Install `kubectl` and make sure it is on your `PATH`, or set `DOT_AGENT_DECK_KUBECTL` to its path, then connect again.
- **`The connection to <name> through kubectl port-forward ended: <reason>. DOT Deck is starting it again.`** The port-forward stopped, for example because the deck's pod restarted or your network dropped. DOT Deck starts it again on its own, waiting a little longer after each failed try, and the notice goes away once the deck answers.
- **`cannot open <name>: …`** names why, such as a context that does not exist or a pod that is not running. Fix what it names: check the context and namespace with `kubectl --context <context> --namespace <namespace> get pods`. When reading the deck's link Secret is what failed, DOT Deck says why in its own words (your account may not read it, it is not in that namespace, the cluster did not accept your credentials, or `kubectl` could not reach the cluster) and does not repeat what `kubectl` said about the Secret.
- **`… answered, but not as a deck in a cluster`**: the name or the id points at something other than a deck in a cluster. Check the registration with `dot-agent-deck remote list`.
- **`the socket path <path> is too long`**: DOT Deck keeps a small socket for each open deck in your runtime directory, and the operating system limits how long a socket's path can be. Set `XDG_RUNTIME_DIR` to a shorter directory that only you can use, such as `/run/user/<your user id>`, then connect again.

## How the connection is protected

The connection from your computer to the deck is encrypted, and each end accepts only the other's own certificate, so a connection that reaches anything other than this deck is refused before a byte of your work crosses it. The certificate and key your computer presents are read from the cluster through `kubectl` each time the deck is opened and kept in memory only: DOT Deck writes neither to a file and puts neither on a command line.

The deck also checks, when it starts and on each connection check, whether its own account may request certificates from the cluster, which would let it pass as any part of Substrate. When it may, or when the check cannot be answered, the Substrate settings in both clients list the warning as a problem, without anyone running the check; [The connection check](substrate.md#the-connection-check) lists it with the other pieces.
