# Connect to a Deck in a Kubernetes Cluster

A DOT Deck (`dot-agent-deck`) installed in a Kubernetes cluster runs its AI coding agents in [Agent Substrate](substrate.md), and you work with it from your own computer, in the TUI or the desktop app, through `kubectl port-forward`. Register the deck once with `dot-agent-deck remote add <name> --kubernetes --context <context> --namespace <namespace>`, then open it with `dot-agent-deck connect <name>` in a terminal, or choose it in the desktop app's **Daemon** selector.

## What you need

- **`kubectl` on your computer**, on your `PATH`. To use one elsewhere, set `DOT_AGENT_DECK_KUBECTL` to its path. It runs with your kubeconfig.
- **The deck, installed in the cluster.** `dot-agent-deck cluster-deck check` says whether the cluster can take one ([Check a cluster before you install](#check-a-cluster-before-you-install)), and `dot-agent-deck cluster-deck prepare --context <context> --namespace <namespace> --name <name> …` prepares its namespace and writes the chart's values, then prints the `helm` command that installs it. Add a `--credential` for each model or git credential its agents use, since that list is fixed at install ([Run Agents in Agent Substrate](substrate.md)). The `--name` given there is the name `remote add` looks for.
- **A kubeconfig context that reaches the deck's namespace** and may list its pods, read its Secrets and port-forward to its pod. Whoever installed the deck can tell you the context, the namespace and the name it was installed with.

## Add a deck in a cluster

DOT Deck can install a deck in a cluster for you, by an agent or by hand, and add it to this computer. Both need `kubectl` on this computer and run with your kubeconfig, so start them from a deck on this computer. A TUI attached to another deck shows the command to run here instead, `dot-agent-deck remote setup --cluster`, and the desktop app asks you to choose **This machine** or **All daemons** in the **Daemon** selector first.

### Let an agent add it

- **Desktop app:** press **Add a deck** at the foot of the Dashboard, or choose it in the **Daemon** selector. Keep **Kubernetes cluster (Substrate)** selected, choose the agent and press **Start the agent**. The agent starts on this computer's daemon, named `add a deck`, in your home directory, and its pane opens once it is running. A daemon too old to start this agent says so, and **Set it up by hand** still works.
- **TUI:** press `A` (**Add a deck**, the `add_deck` key in [Keyboard Shortcuts](keyboard-shortcuts.md)), keep **Kubernetes cluster (Substrate)** selected, choose the agent with `Left` / `Right`, and press `Enter`. The agent starts in a new card named `add a deck`, in your home directory.
- **Terminal:** `dot-agent-deck remote setup --cluster` starts the same agent on the daemon running on this computer, and takes `--command` as [`remote setup`](remote-environments.md#let-an-agent-add-the-host) does.

The agent asks which cluster and context, the namespace and name, which credentials the deck's agents need and their default size, and how you install things (the `helm` command, or a GitOps repository). It runs the check, `prepare`, the install, `verify` and `remote add --kubernetes`, and ends with the Substrate owner's step. Its instructions tell it to ask you before each command that changes the cluster, and to store a credential by piping it from your file or variable into `kubectl create secret`, which keeps the value out of command arguments, files and the conversation. Never paste a key into its pane.

**DOT Deck refuses a start command with an option that lets the agent run commands without asking**, such as Claude Code's `--dangerously-skip-permissions` or Codex's `--yolo`, and names the option. It also refuses one it cannot read for sure:

- It has to start an agent DOT Deck knows by its own name: `claude`, `opencode`, `pi`, `codex` or `agy`, directly or through `sudo`, `env`, `nohup`, `devbox run`, `sh -c` or a package runner such as `npx`. A script of your own (`./start.sh`) is refused.
- After a package runner, give the agent's name or its own npm package: `npx claude` or `npx @anthropic-ai/claude-code@latest`.
- It has to be one plain command: no `;`, `&&`, `|`, `$FLAGS`, `$(…)`, `*` or redirection outside single quotes. On Windows, `%`, `!`, `^` and `'` are refused too.
- It takes no option or variable that names a file of settings, gives the agent settings or connects it to a server, such as `--settings`, `--mcp-config`, `--profile`, `CLAUDE_CONFIG_DIR=…` or `devbox run --env-file`. An option that picks a model, a name or a prompt is fine.

If your command is refused, type the agent's own command, such as `claude`, for this start, and put a setting it needs in the agent's own settings file.

What a launcher adds from its own configuration, a shell alias, or an agent's own settings file that allows commands is not inspected. **Pi** cannot hold a command until you approve it, so choose another agent if you want each command held.

### Set it up by hand

Open **Add a deck**, keep **Kubernetes cluster (Substrate)** selected and choose **Set it up by hand**: press `m` in the TUI (after `A`), or the button or `m` in the desktop app. The screen, **Add a deck in a Kubernetes cluster**, shows these fields, and whether it found `kubectl` and `helm` on this computer, with their versions:

| Field | Default |
| --- | --- |
| **Kubeconfig** | `kubectl`'s own (`KUBECONFIG`, then `~/.kube/config`) |
| **Cluster** | the kubeconfig's current context; `Left` / `Right` in the TUI, or the list in the desktop app, choose another |
| **Namespace** | `dot-agent-deck`, created if missing |
| **Deck name** | none: 1 to 40 lowercase letters, digits or `-` |
| **Agent CPU**, **Agent memory** | none; the check suggests a size that lets two agents share a worker |
| **Advanced**: **Storage class**, **Credentials** | the cluster's default class; any number of credentials, each a purpose (`anthropic`, `claude-subscription`, `openai`, `git:<host>`, `custom:<host>`) and its Secret |

In the TUI, `Up` / `Down` choose a row, `Enter` edits it and `Enter` again keeps it, `Left` / `Right` change the cluster or a credential's purpose, `p` types a purpose such as `git:gitlab.example.com`, and `d` removes a credential. In the desktop app you type into the fields, open **Advanced** to see the storage class and the credentials, and use **Add a credential** and the bin beside a row; a purpose is typed or chosen from the list. In both, a value that looks like a key is refused and not shown: the desktop app's field empties and reads `(hidden: it looks like a credential)`.

`a`, `c`, `i`, `o` and `m` do the same in both clients; in the desktop app a letter key works when the keyboard is not in a field.

- `c` (**Check**) runs [the check](#check-a-cluster-before-you-install) and shows its lines in place.
- `i` (**Install**) runs the check, `prepare`, `helm` and waits for the deck, each as a line of progress, then adds it to this computer. When the only problem is a Substrate version that cannot be read, the button reads **Install anyway**. Without `helm` 3.14 or later it reads **Prepare and show the command**: it lists what it writes (the namespace, the deck's two link Secrets and a values file on this computer), and **Write them and show the command** (`Enter` in the TUI) writes them and shows the `helm` command, to run yourself or commit for your GitOps tool, then the `remote add` command. **Back** (`Escape`) writes nothing. Without `kubectl` nothing can run, and the screen says how to install it.
- **Decks already in this cluster that your kubeconfig can reach** lists the decks found, each with **Add**. In the TUI, `Tab` moves to the list, `a` adds the selected one and `Shift+Tab` comes back.

`Escape` goes back a screen, and does nothing while the install runs.

Once the deck is added, the screen shows whether it is ready, and checks again until it is: **Waiting for the Substrate owner's step** names the command a Substrate owner has to run. `o` (**Open it now**) opens the new deck.

A deck in a cluster that is not ready yet says so, and is checked again every minute until it is: on the TUI's bottom line when the TUI is attached to it, and in the desktop app on the deck's section of the Dashboard, with the lines that do not pass and the owner's command.

### Change install settings

Open **Change install settings** from a setting marked **set at install** in the deck's Substrate settings: in the TUI, press `,` and `Enter` on that setting; in the desktop app, open **Settings** → **Substrate** and press the button beside it. It lists what the install fixed, read-only, and the agents' default size under **Agent size**: edit the CPU or the memory (`Enter`, then `Enter` again in the TUI; **Edit**, then **Save** in the desktop app) and it is saved to the deck at once, for agents started afterwards.

**Ask an agent** (`a` in the TUI) is for the rest, which changes only with the deck's install. The desktop app opens **Add a deck** on **Kubernetes cluster (Substrate)**, saying what to tell the agent; press **Start the agent**. The TUI shows the command to run on this computer instead, `dot-agent-deck remote setup --cluster`. The agent changes a deck's size with `dot-agent-deck substrate set --deck <name>`. `Escape` or **Back** goes back. In the TUI, `c` (**Change credentials**) opens the deck's credentials list to change: see [Change a deck's credentials](#change-a-decks-credentials).

## Check a cluster before you install

```bash
dot-agent-deck cluster-deck check --context prod --namespace agent-decks --name team-deck
```

The command writes nothing to the cluster. It prints one line for each of these, with what to do about a problem:

| Line | What it checks |
| --- | --- |
| **Cluster** | `kubectl` reaches the cluster of that context and is signed in. |
| **Substrate** | Agent Substrate is installed, in a version this DOT Deck works with. |
| **Permission to install** | You may do in the namespace what the install and the connection to the deck need: read and write Secrets, ConfigMaps, ServiceAccounts and StatefulSets, read Pods and Services, and port-forward to Pods (`create` on `pods/portforward`). |
| **Storage** | The deck's own volume has a StorageClass: the cluster's default, or the one you pass with `--storage-class`. |
| **Name** | The namespace has no deck of that name, and no other Helm release of that name, which the install would replace. After an install of this deck failed, you can install again. If one was interrupted, the line gives the command that clears it. Other decks there are listed with their ids. |
| **Agent size** | A CPU and memory size that lets two agents share one of the cluster's workers, as the `--cpu` and `--memory` to give `prepare`. It is a suggestion and never fails. |
| **Credentials** | One line for each `--credential` you pass, as you will pass it to `prepare`: whether its Secret is there with the keys it needs. A Secret you have not created yet is a warning. |

The exit code is 0 when no line failed, 1 when one did, and 3 when a line is a warning for you to accept or fix.

**When Substrate's version cannot be read**, for example because it was built from source, the **Substrate** line is a warning and `prepare` stops before it creates anything. If you know the cluster runs a supported version, pass `--allow-unknown-substrate-version` to both commands. The option does not accept a version that was read and is not supported.

## Find decks in a cluster

```bash
dot-agent-deck remote list --discover --context prod
```

This lists the decks in the namespaces your account can search, whoever installed them, with each one's name, namespace, id and whether it is running, and the `remote add` command that adds it to this computer. It names a namespace it could not search. Add `--kubeconfig <path>` to use another kubeconfig.

## Register the deck

```bash
dot-agent-deck remote add team-deck --kubernetes --context prod --namespace agent-decks
```

DOT Deck finds the deck installed under that name in the namespace, connects to it once to check it, and records it on this computer. The name must differ from your ssh remotes' names.

| Option | What it is |
| --- | --- |
| `--context <context>` | The kubeconfig context of the deck's cluster. Required. |
| `--namespace <namespace>` | The deck's namespace. Required. |
| `--kubeconfig <path>` | The kubeconfig `kubectl` reads. Without it, `kubectl` uses its own default. |
| `--id <id>` | The deck's id, when more than one deck in the namespace was installed with that name. |

`dot-agent-deck remote list` shows the registered decks in clusters after the ssh remotes, and `dot-agent-deck remote remove <name>` forgets one. Removing it changes nothing in the cluster: the deck and its agents keep running. An open desktop app picks up a deck registered or removed this way within a few seconds.

**Test a registered deck** with `dot-agent-deck remote test <name>`, as for an ssh remote. It exits with 0 when the deck answers and is compatible, and 1 when not.

## Open the deck from the TUI

```bash
dot-agent-deck connect team-deck
```

`dot-agent-deck connect` with no name opens the only deck you registered, or lists your ssh remotes and your decks in clusters and reads a number.

The TUI opens on the deck in the cluster, with its agents, as it does on a deck on your computer.

**Ctrl+C offers Detach and Cancel, and no Stop.** Detach closes the TUI and leaves the deck and its agents running in the cluster.

## Open the deck from the desktop app

The **Daemon** selector lists every registered deck in a cluster after the ssh remotes, by its name; point at it to see its context and namespace, after `kubectl:`. Choose it to open it, or choose **All daemons** to see it beside your other decks. The app opens the connection when it needs it and keeps it open while the deck is shown.

The deck's menu offers no **Stop daemon** and no **Replace daemon**: its cluster keeps it running. The app's **Add a deck** adds a deck in a cluster as well as one reached over ssh ([Add a deck in a cluster](#add-a-deck-in-a-cluster)).

## Check an installed deck

```bash
dot-agent-deck cluster-deck verify --context prod --namespace agent-decks --name team-deck
```

Run it after the install, after an upgrade, and when the deck does not answer. It writes nothing, and works for a deck installed with `helm` or by a GitOps tool. It prints a line for each of these and exits with 1 when one fails:

- **Deck** and **Pod**: the deck is installed and its pod runs. When it does not, the line says why, such as an image that cannot be pulled, no room in the cluster, or the last thing the deck said before it stopped.
- **Containers**, **Security context** and **Mounts**: the pod has the container, the security context and the mounts of DOT Deck's chart. Its image and command are not compared.
- **Network**: no Service selects the deck's pod, since the deck is reached through `kubectl port-forward`.
- **Link keys**: the two Secrets that protect the connection exist, and no tool such as Helm, Argo CD or Flux owns them.
- **Credentials**: one line for each credential the deck was installed with: whether its Secret is there with the keys it needs, and whether the deck may use it, which is the Substrate owner's step from `cluster-deck owner-commands`. A missing Secret or key fails, a missing owner's step is a warning that names the command, and a Secret your account may not read is noted as not checked. It reads the names of a Secret's keys, never their values.

## Change a deck's Substrate settings from your computer

Add `--deck <name>` to `dot-agent-deck substrate show`, `set`, `test` or `allow`, with the name `dot-agent-deck remote list` shows for the deck:

```bash
dot-agent-deck substrate show --deck team-deck
dot-agent-deck substrate set size.memory 8Gi --deck team-deck
dot-agent-deck substrate allow pypi.org --all-agents --deck team-deck      # for every agent on it
dot-agent-deck substrate allow pypi.org --pane <pane id> --deck team-deck  # for one agent
```

It works for decks in clusters. For a deck on a server you reach over ssh, run the command on that server.

**Agents may change sizes only.** In an agent's pane of another deck, `substrate set --deck <name>` takes `size.cpu` and `size.memory`, and everything else is refused with a message asking the agent to ask you. This prevents mistakes; it is not a security boundary.

## Remove a deck in a cluster

Removing a deck deletes every one of its agents and their sandboxes, uninstalls the deck and deletes its keys and this computer's entry for it, after one confirmation. Nothing is saved first. Your credential Secrets, the namespace, branches on the remote and sandboxes the deck did not make are not deleted. Remove it this way rather than with `helm uninstall`, which leaves its agents running in the cluster with nothing to clean them up.

- **Desktop app:** on the Dashboard, open the deck's **⋯** menu and choose **Remove deck**. The dialog names the deck and how many agents it has; **Remove deck** (or `Enter`) removes it, and each step is shown as it runs: checking your access, deleting the agents, uninstalling the deck, deleting its keys and this entry. The deck then leaves the Dashboard within a few seconds.
- **TUI:** attached to the deck, press `D` (**Remove deck**). The confirmation names the same things, `Enter` removes it, and the same steps are shown. Once the deck is gone, `Enter` closes the TUI.
- **Command line:** `dot-agent-deck remote remove <name> --uninstall` asks the same question on the terminal; add `--yes` to skip it. It exits 0 when the deck is removed, 1 when it refused, failed or got no answer, and 4 when the removal is incomplete or waits for you to remove the deck from its repository.

From an agent's pane, removing or upgrading a deck in a cluster and changing its credentials are refused, with a message asking the agent to ask you to do it.

Once you confirm, the deck starts no more agents, and its Substrate settings read **Being removed** in both clients. When it ends, it prints the commands a Substrate owner runs to finish. Keep them: they cannot be printed again once the deck and its keys are deleted.

**When the deck's atespace holds a sandbox the deck did not make**, such as another deck's, or one it made before its storage was lost, that sandbox stays, and so do the agent templates, which it may need. The removal still finishes, and the result names each one with the command that deletes it. If another deck uses them, leave them, and leave out steps 2 and 4 of the Substrate owner's commands, which are for the whole atespace. If nothing does, a Substrate owner deletes the sandboxes, then the templates, and then runs every step.

When something stops it, nothing after that step runs, and running Remove again carries on from where it stopped:

- **Removal is incomplete**: something the deck could not delete is listed with why and the command that deletes it by hand; the deck stays installed.
- **A deck installed from a repository** (Argo CD, Flux, or a plain render applied with `kubectl`): its agents are deleted and it starts no more, but it is not uninstalled. Remove it from the repository its tool applies, then press Remove again to delete its keys and this entry.
- **The Helm release is not this deck's**, or could not be checked: nothing was removed, and the message says what was found and gives the commands that delete this deck by hand.
- **The removal did not reach the deck, or the deck refused it**: nothing was removed, and the message gives the commands to remove it by hand.
- **The deck's answer was lost**: the deck may have deleted some or all of its agents. Press Remove again: the deck carries on and says what is left.
- **The deck's entry on this computer changed after you were asked**: nothing was changed. Open the deck again and try again.
- **The deck is no longer in the cluster**: its keys and this entry are deleted, and the message says its sandboxes could not be checked, with the commands a Substrate owner runs to check and delete what is left.

## Upgrade a deck in a cluster

**If the deck is managed another way, for example through GitOps with Argo CD or Flux, do not upgrade it here: upgrade it through that tool.** Upgrade runs `helm upgrade` with your Kubernetes access, keeping the deck's values, to this client's version, and waits until the new pod has replaced the old one and the deck runs.

- **Desktop app:** press **Upgrade** on the deck's section of the Dashboard, shown when the deck is older than the app, or choose **Upgrade** in its **⋯** menu. **Upgrade decks in a cluster**, in the same menu, upgrades every deck in a cluster on this computer's list. Each shows the warning once first.
- **TUI:** attached to the deck, `u` upgrades it and `U` upgrades every deck in a cluster on this computer's list, each after the warning. `↑`/`↓` and `PgUp`/`PgDn` scroll a long list or result.
- **Command line:** `dot-agent-deck remote upgrade <name>` asks first, and `--yes` skips the question. `remote upgrade --all` includes decks in clusters; with `--json`, which asks nothing, each one is listed as skipped, saying to upgrade it by name, and the command exits non-zero. `remote upgrade <name> --json` for a deck in a cluster is refused before anything runs.

In both clients, `Enter` confirms and `Esc` cancels, once the window is big enough to show the whole warning.

A deck whose pod runs this version is left as it is, and a newer one is not downgraded. Running agents come back after the pod is replaced, as they do after any restart.

If the deck's workload was changed with `kubectl`, for example with `kubectl label`, Helm can refuse to upgrade it. The message names the field, and for a label or an annotation the `kubectl` command that undoes the change; run it, then try again.

## Put the list of agents back

A deck in a cluster keeps the list of its agents in the file `actor-map.json` on its volume. When a `Problem:` line says that sandboxes are not in that list, because the file was moved away or an older copy was put back, stop the deck, put the right file back and start the deck. Do it in that order: a running deck writes the file again, over the copy you put there. **Do not uninstall the deck to stop it**, because that deletes its volume.

1. Find the deck's name and stop it. A deck managed by a GitOps tool such as Argo CD or Flux is started again by that tool, so pause it there first. The agents keep running meanwhile.

   ```bash
   NAMESPACE=agent-decks
   kubectl -n "$NAMESPACE" get statefulsets          # dot-agent-deck-<id>
   DECK=dot-agent-deck-k7m2q4xa
   kubectl -n "$NAMESPACE" scale statefulset "$DECK" --replicas=0
   kubectl -n "$NAMESPACE" wait --for=delete "pod/$DECK-0" --timeout=2m
   ```

2. Open the deck's volume in a pod of its own, since the deck's image has no shell:

   ```bash
   kubectl -n "$NAMESPACE" run "$DECK-volume" --image=busybox:1.37 --restart=Never --overrides='{
     "spec": {
       "securityContext": {"runAsNonRoot": true, "runAsUser": 65532, "runAsGroup": 65532, "fsGroup": 65532, "seccompProfile": {"type": "RuntimeDefault"}},
       "containers": [{
         "name": "volume", "image": "busybox:1.37", "command": ["sleep", "3600"],
         "securityContext": {"allowPrivilegeEscalation": false, "capabilities": {"drop": ["ALL"]}},
         "volumeMounts": [{"name": "state", "mountPath": "/var/lib/dot-agent-deck"}]
       }],
       "volumes": [{"name": "state", "persistentVolumeClaim": {"claimName": "state-'"$DECK"'-0"}}]
     }
   }'
   kubectl -n "$NAMESPACE" wait --for=condition=Ready "pod/$DECK-volume" --timeout=2m
   STATE=/var/lib/dot-agent-deck/.local/state/dot-agent-deck
   kubectl -n "$NAMESPACE" exec "$DECK-volume" -- ls -l "$STATE"
   ```

3. Put the right list back, from a copy you moved away on the volume or from one on your computer:

   ```bash
   # A copy on the volume, here one named actor-map.json.old
   kubectl -n "$NAMESPACE" exec "$DECK-volume" -- cp "$STATE/actor-map.json.old" "$STATE/actor-map.json"
   # Or a copy on your computer
   kubectl -n "$NAMESPACE" exec -i "$DECK-volume" -- sh -c "umask 077; cat > $STATE/actor-map.json" < actor-map.json
   ```

4. Delete that pod and start the deck:

   ```bash
   kubectl -n "$NAMESPACE" delete pod "$DECK-volume" --wait=true
   kubectl -n "$NAMESPACE" scale statefulset "$DECK" --replicas=1
   ```

The deck takes the agents in that list back and no longer names their sandboxes.

## Change a deck's credentials

The deck's credentials are one list, fixed at install. Changing it replaces the deck's pod through Helm, with the same warning as Upgrade about decks managed another way. Agents started afterwards get the new list; a running agent keeps the credentials it started with until it is restarted.

- **Desktop app:** under **Settings** → **Substrate**, open **Change install settings** with the button beside a setting marked **set at install**, then press **Change credentials** (or `c`). Edit, add and remove rows; **Apply** (or `a`, when the keyboard is not in a field) asks once with the new list before it runs.
- **TUI:** in **Change install settings**, press `c` (**Change credentials**). `↑`/`↓` choose a row, `Enter` edits its Secret, `p` what it is for, `n` adds one, `d` deletes one, and `a` (**Apply**) asks once with the new list before it runs.
- **Command line:** `dot-agent-deck cluster-deck credentials --context <context> --namespace <namespace> --name <name> --credential anthropic=agent-secrets/anthropic/api-key …` with the whole new list, or `--none` for no credentials. It asks first; `--yes` skips the question.

Each row names a Kubernetes Secret, never its value. After a change, a Substrate owner runs `dot-agent-deck cluster-deck owner-commands` again, so the deck may use each new Secret.

## When an upgrade or a credentials change is refused

When **Upgrade** or **Change credentials** cannot run, both clients say `<name> was not changed`, why, and what to do:

- **`helm` was not found**: install `helm` 3.14 or later on this computer.
- **Access was denied**: ask the cluster's administrator for permission to read Secrets in the deck's namespace.
- **The Helm release is not this deck's**: make the change the way the deck was installed, or ask whoever installed it to correct the release its StatefulSet names.
- **The deck was installed by Argo CD, Flux or a plain render**: make the change there.

## When the connection fails

Both clients say what went wrong in the same words: the TUI below its button bar, or before it starts when `connect` cannot open the deck, and the desktop app on the deck's banner, with **Reconnect**, which is also what to press after the deck's keys were replaced.

- **`kubectl was not found.`** Install `kubectl` and make sure it is on your `PATH`, or set `DOT_AGENT_DECK_KUBECTL` to its path, then connect again.
- **`The connection to <name> through kubectl port-forward ended: <reason>. DOT Deck is starting it again.`** The port-forward stopped, for example because the deck's pod restarted or your network dropped. DOT Deck starts it again on its own, and the notice goes away once the deck answers.
- **`cannot open <name>: …`** names why, such as a context that does not exist or a pod that is not running. Fix what it names: check the context and namespace with `kubectl --context <context> --namespace <namespace> get pods`.
- **`… answered, but not as a deck in a cluster`**: the name or the id points at something other than a deck in a cluster. Check the registration with `dot-agent-deck remote list`.
- **`the socket path <path> is too long`**: set `XDG_RUNTIME_DIR` to a shorter directory that only you can use, such as `/run/user/<your user id>`, then connect again.

## How the connection is protected

The connection from your computer to the deck is encrypted, and one that reaches anything other than this deck is refused. The certificate and key your computer presents are read from the cluster each time the deck is opened and are not written to a file.
