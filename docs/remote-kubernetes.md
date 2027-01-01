# Run a Deck in a Kubernetes Cluster

DOT Deck (`dot-agent-deck`) can run in a Kubernetes cluster with [Agent Substrate](https://github.com/agent-substrate/substrate), where each AI coding agent gets a sandbox of its own and keeps working while your computer is off. You work with that deck from your computer, in the desktop app or the TUI. To install one, press **Add a deck** at the foot of the desktop app's Dashboard, or `A` in the TUI, and choose **Kubernetes cluster (Substrate)**.

This page goes from an empty cluster to a first agent and a first team, then covers upgrading, changing and removing the deck. The other pages about a deck in a cluster:

- [Agents on a Deck in a Cluster](substrate.md): the agent image, which agents run there and what cannot, badges, sleep and settings.
- [Credentials, Network and Isolation](substrate-credentials.md): model keys, git tokens and the sites an agent may reach.
- [Start a Team from a Repository](substrate-teams.md): branches, sizes, dispatching and approvals.
- [Troubleshoot a Deck in a Cluster](remote-kubernetes-troubleshooting.md): failed starts, memory, lost connections, the deck's log.

## What you need

- **A Kubernetes cluster with Agent Substrate 1.x.** DOT Deck does not install or operate Substrate: use [Substrate's own installer](https://github.com/agent-substrate/substrate). DOT Deck is tested with Substrate 1.0.1.
- **A Substrate owner**, you or somebody else, who runs a few commands once so that the deck may start agents.
- **`kubectl` on your computer**, on your `PATH` or named by `DOT_AGENT_DECK_KUBECTL`, with a kubeconfig context for the cluster. It must be allowed to create what the deck needs in its namespace; the [check](#check-a-cluster-before-you-install) says whether it is.
- **`helm` 3.14 or later on your computer**, unless a GitOps tool such as Argo CD or Flux installs the deck.
- **A key for your agents' model provider**, and a git token for private repositories and for pushing. Both go into Kubernetes Secrets ([Put a key in the cluster](substrate-credentials.md#put-a-key-in-the-cluster)).

The chart and the images come from `ghcr.io/vfarcic`, in the version of the DOT Deck on your computer.

**Install a deck only in a cluster where its reach is acceptable.** Substrate lets a deck that may use its router reach every agent in the cluster, in every atespace (Substrate's namespace for agents), not only its own.

## Add a deck in a cluster

An agent can install the deck with you, or you do it by hand. Both run on your computer with your kubeconfig, so start them from the deck on this computer: in the desktop app, choose **This machine** or **All daemons** in the **Daemon** selector first. A TUI attached to another deck shows the command to run instead.

### Let an agent add it

- **Desktop app:** press **Add a deck**, keep **Kubernetes cluster (Substrate)** selected, choose the agent and press **Start the agent**.
- **TUI:** press `A`, keep **Kubernetes cluster (Substrate)** selected, choose the agent with `Left` / `Right` and press `Enter`.
- **Terminal:** run `dot-agent-deck remote setup --cluster`. It takes `--command` as [`remote setup`](remote-environments.md#let-an-agent-add-the-host) does.

The agent starts on this computer as `add a deck`. It asks for the cluster, the namespace, the deck's name, the credentials and the agents' default size, and how you install things: `helm`, or a GitOps repository. Then it checks the cluster, installs the deck, adds it to this computer and ends with the Substrate owner's step. It is told to ask you before each command that changes something. Never paste a key into its pane: it stores a key from a file or variable you name.

**DOT Deck refuses a start command that lets the agent run commands without asking**, such as `claude --dangerously-skip-permissions` or `codex --yolo`, and one it cannot read for sure:

- The command starts `claude`, `opencode`, `pi`, `codex` or `agy` by name, directly or through `sudo`, `env`, `nohup`, `devbox run`, `sh -c` or a package runner such as `npx`. A script of your own is refused.
- It is one plain command, without `;`, `&&`, `|`, `$…`, `*` or redirection outside single quotes. On Windows, `%`, `!`, `^` and `'` are refused too.
- It names no settings file, settings or server, as `--settings`, `--mcp-config`, `--profile` or `CLAUDE_CONFIG_DIR=…` do. Options for a model, a name or a prompt are fine.

If yours is refused, type the agent's own command, such as `claude`. What a launcher's or the agent's own settings file allows is not checked. **Pi** cannot hold a command until you approve it, so choose another agent if you want each command held.

### Set it up by hand

Open **Add a deck**, keep **Kubernetes cluster (Substrate)** selected and choose **Set it up by hand** (`m`). Fill in the fields:

| Field | Default |
| --- | --- |
| **Kubeconfig** | `kubectl`'s own (`KUBECONFIG`, then `~/.kube/config`) |
| **Cluster** | the kubeconfig's current context |
| **Namespace** | `dot-agent-deck`, created if missing |
| **Deck name** | none: 1 to 40 lowercase letters, digits or `-` |
| **Agent CPU**, **Agent memory** | none; the check suggests a size that lets two agents share a worker |
| **Advanced**: **Storage class**, **Credentials** | the cluster's default class; any number of credentials, each a purpose such as `anthropic` or `git:github.com` and its Secret |

Then, in both clients (in the desktop app a letter key works when the keyboard is not in a field):

1. `c` (**Check**) runs [the check](#check-a-cluster-before-you-install) and shows its lines.
2. `i` (**Install**) installs the deck, waits for it and adds it to this computer. It reads **Install anyway** when the only problem is a Substrate version that cannot be read.
3. Once the deck is added, the screen shows whether it is ready. **Waiting for the Substrate owner's step** names the command that prints what a Substrate owner has to run.
4. `o` (**Open it now**) opens the deck.

**Without `helm` 3.14 or later**, or to commit the files to a GitOps repository, the button reads **Prepare and show the command**. It lists what it writes: the namespace, the deck's two Secrets for the connection, and a values file on this computer. **Write them and show the command** then shows the `helm` command to run yourself. **Back** (`Escape`) writes nothing.

In the TUI, `Up` / `Down` choose a row, `Enter` edits it and keeps it, `Left` / `Right` change the cluster or a credential's purpose, `p` types a purpose, and `d` removes a credential. A value that looks like a key is refused and not shown.

**Decks already in this cluster that your kubeconfig can reach** lists the decks found, each with **Add**. In the TUI, `Tab` moves to the list and `a` adds the selected one.

### From the command line

```bash
dot-agent-deck cluster-deck check --context prod --namespace agent-decks --name team-deck
dot-agent-deck cluster-deck prepare --context prod --namespace agent-decks --name team-deck \
  --cpu 2 --memory 8Gi --values-file deck.yaml \
  --credential anthropic=agent-secrets/anthropic/api-key
# run the helm command that prepare prints, then:
dot-agent-deck cluster-deck owner-commands --context prod --namespace agent-decks --name team-deck
dot-agent-deck cluster-deck verify --context prod --namespace agent-decks --name team-deck
dot-agent-deck remote add team-deck --kubernetes --context prod --namespace agent-decks
```

`prepare` creates the namespace and the connection's Secrets, and writes the chart's values, which hold no key. `owner-commands` prints the commands for a Substrate owner. [`verify`](#check-an-installed-deck) says whether the deck runs as it should.

## Check a cluster before you install

`dot-agent-deck cluster-deck check --context <context> --namespace <namespace> --name <name>` writes nothing to the cluster. It prints one line for each of these, with what to do about a problem:

| Line | What it checks |
| --- | --- |
| **Cluster** | `kubectl` reaches the cluster and is signed in. |
| **Substrate** | Agent Substrate is installed, in a version this DOT Deck works with. |
| **Permission to install** | You may read and write Secrets, ConfigMaps, ServiceAccounts and StatefulSets in the namespace, read Pods and Services, and port-forward to Pods. |
| **Storage** | The deck's volume has a StorageClass: the cluster's default, or the one in `--storage-class`. |
| **Name** | The namespace has no deck and no other Helm release of that name. After a failed install you can install again; for an interrupted one, the line gives the command that clears it. |
| **Agent size** | A suggested CPU and memory that lets two agents share one of the cluster's workers. It never fails. |
| **Credentials** | One line for each `--credential` you pass: whether its Secret is there with the keys it needs. A missing Secret is a warning. |

The exit code is 0 when no line failed, 1 when one did, and 3 when a line is a warning for you to accept or fix.

When Substrate's version cannot be read, for example because it was built from source, `prepare` stops before it creates anything. If you know the cluster runs a supported version, pass `--allow-unknown-substrate-version` to both commands.

## Open the deck

**Desktop app:** choose the deck by its name in the **Daemon** selector, or **All daemons** to see it beside your other decks. Its menu has no **Stop daemon** and no **Replace daemon**, because the cluster keeps it running.

**TUI:** run `dot-agent-deck connect team-deck`. Without a name, `connect` opens your only deck, or lists your decks and reads a number. `Ctrl+C` offers **Detach** and **Cancel**: detaching leaves the deck and its agents running.

A deck that is not ready says so, on its section of the Dashboard or on the TUI's bottom line, with what is missing, and is checked again every minute.

**On another computer**, find the decks in the cluster and add one, whoever installed it:

```bash
dot-agent-deck remote list --discover --context prod
dot-agent-deck remote add team-deck --kubernetes --context prod --namespace agent-decks
```

| Option of `remote add --kubernetes` | What it is |
| --- | --- |
| `--context <context>` | The kubeconfig context of the deck's cluster. Required. |
| `--namespace <namespace>` | The deck's namespace. Required. |
| `--kubeconfig <path>` | The kubeconfig `kubectl` reads, when it is not its default. |
| `--id <id>` | The deck's id, when several decks in the namespace have that name. |

The name must differ from your ssh remotes' names. `dot-agent-deck remote test <name>` tests the connection, and `dot-agent-deck remote remove <name>` forgets the deck on this computer only: it keeps running in the cluster.

DOT Deck reaches the deck through your own `kubectl port-forward`. The connection is encrypted, and one that reaches anything other than this deck is refused.

## Start your first agent

An agent on a deck in a cluster starts from a git repository, not from a directory: its sandbox has none of your files, so it clones the repository over HTTPS.

1. Open **New agent** on the deck (`Ctrl+n` in the TUI).
2. Give the **Repository**, such as `https://github.com/acme/widgets`. **Branch** and **Subdirectory**, the folder the agent starts in, are optional.
3. Under **Start**, choose **one agent**.
4. Give the **Command** that starts it, such as `claude`. A shell is refused. Change **CPU** or **Memory** when the deck's default does not fit.
5. Press **Review**. The deck reads the repository and shows what would run: the command, the credentials, the commit, and whether a person approved it before.
6. Press **Start** (`s` in the TUI). That approves what is shown on this deck, for later starts too.

You type to the agent, read it and stop it from its pane, as with any other agent. The deck asks you again when something that decides what the agent may do changes: [What asks you again, and what is only listed](substrate-teams.md#what-asks-you-again-and-what-is-only-listed).

**The deck and the agent have to reach the repository's host.** `github.com` is allowed unless you turned the defaults off; allow another host in [`network.allow`](substrate-credentials.md#what-an-agent-can-reach), or list a git credential for it. A private repository needs a [git credential](substrate-credentials.md#which-credential-each-agent-gets). Do not put a user name, a password or a token in the URL.

The clone is in `/deck/work/<repository>` in the sandbox. Submodules and Git LFS files are not fetched.

## Start your first team

Commit a `.dot-agent-deck.toml` with an [orchestration](orchestration.md) to the repository, and install the deck with a git credential that may push. Then open **New agent**, give the **Repository**, choose **a team from the repository** under **Start**, write its **Task**, and press **Review** and **Start**. Each agent gets a sandbox, a clone and a branch of its own. [Start a Team from a Repository](substrate-teams.md) goes from there to merged work, and covers **a dispatcher**, the third choice under **Start**.

## Keep the work, and close an agent

**An agent's commits and files exist only in its sandbox until it pushes them.** With a git credential it can push its branch and open a pull request. Ask it to, for example "commit everything, push the branch and open a pull request", and check the branch on your git host before you close the agent.

**Closing an agent**, from either client or with `dot-agent-deck close`, deletes its sandbox and everything not pushed. Both clients ask first: `The agent's sandbox and everything in it will be deleted.` The deck does not check for work that was not pushed. When the deletion fails, the deck lists it on a `Problem:` line of its Substrate settings and tries again every hour.

Restarting an agent in its pane (`dot-agent-deck pane restart`) keeps its sandbox and its clone. For a clean start, close it and start a new one.

An agent that ended without being closed stays listed, with why, until you close it ([When an agent ended or the deck lost it](remote-kubernetes-troubleshooting.md#when-an-agent-ended-or-the-deck-lost-it)).

## Upgrade a deck in a cluster

**If a GitOps tool such as Argo CD or Flux manages the deck, do not upgrade it here: upgrade it through that tool.** Upgrade runs `helm upgrade` with your Kubernetes access, to the version of the DOT Deck on your computer, and keeps the deck's values. Agents keep running meanwhile ([When the deck restarts](substrate.md#when-the-deck-restarts)).

- **Desktop app:** press **Upgrade** on the deck's section of the Dashboard, shown when the deck is older than the app, or in its **⋯** menu. **Upgrade decks in a cluster**, in the same menu, upgrades all of them.
- **TUI:** attached to the deck, press `u`, or `U` for every deck in a cluster on this computer's list.
- **Command line:** `dot-agent-deck remote upgrade <name>` asks first; `--yes` skips the question. `remote upgrade --all` includes decks in clusters. With `--json`, which asks nothing, they are skipped and the command exits non-zero.

A deck that already runs this version is left as it is, and a newer one is not downgraded. If the deck uses [an image of your own](substrate.md#use-an-image-of-your-own), build it for the new version too.

## Change a deck's credentials

The deck's credentials are one list, fixed at install. Changing it replaces the deck's pod through Helm, so the same GitOps rule applies as for an upgrade. A running agent keeps the credentials it started with until it is restarted or closed.

- **Desktop app:** in **Settings** → **Substrate**, press the button beside a setting marked **set at install** to open **Change install settings**, then **Change credentials** (`c`). Edit the rows and press **Apply** (`a`).
- **TUI:** press `,`, then `Enter` on a setting marked **set at install**, then `c`. `Enter` edits a row's Secret, `p` what it is for, `n` adds a row, `d` deletes one, and `a` applies the list.
- **Command line:** `dot-agent-deck cluster-deck credentials --context <context> --namespace <namespace> --name <name> --credential anthropic=agent-secrets/anthropic/api-key …` with the whole new list, or `--none`.

Each asks once before it runs. When a Secret is in a namespace the deck did not use before, a Substrate owner runs the commands of `dot-agent-deck cluster-deck owner-commands` again.

## Change install settings

**Change install settings** lists what the install fixed, read-only, and **Agent size**, the agents' default CPU and memory, which you edit and save there for agents started afterwards. **Ask an agent** (`a` in the TUI) is for the rest: the desktop app opens **Add a deck** and says what to tell the agent, and the TUI shows the command to run on your computer.

### Change a deck's Substrate settings from your computer

Add `--deck <name>` to `dot-agent-deck substrate show`, `set`, `test` or `allow`, with the name from `dot-agent-deck remote list`:

```bash
dot-agent-deck substrate show --deck team-deck
dot-agent-deck substrate set size.memory 8Gi --deck team-deck
dot-agent-deck substrate allow pypi.org --all-agents --deck team-deck
```

An agent in a pane of another deck may change only `size.cpu` and `size.memory` this way. This prevents mistakes; it is not a security boundary.

## Check an installed deck

`dot-agent-deck cluster-deck verify --context <context> --namespace <namespace> --name <name>` writes nothing, and works for a deck that `helm` or a GitOps tool installed. Run it after an install or an upgrade, and when the deck does not answer. It exits with 1 when a line fails:

- **Deck** and **Pod**: the deck is installed and its pod runs. If not, the line says why, such as an image that cannot be pulled or no room in the cluster.
- **Containers**, **Security context** and **Mounts**: the pod is the one DOT Deck's chart makes. Its image and command are not compared.
- **Network**: no Service selects the deck's pod.
- **Link keys**: the two Secrets for the connection exist, and no tool such as Helm, Argo CD or Flux owns them.
- **Credentials**: for each credential, whether its Secret holds the keys it needs, and whether the deck may use it. A missing owner's step is a warning that names the command. It reads the names of a Secret's keys, never their values.

## Remove a deck in a cluster

Removing a deck deletes its agents and their sandboxes, uninstalls it, and deletes its connection keys and this computer's entry for it, after one confirmation. Nothing is saved first. Your credential Secrets, the namespace and branches on the remote stay. **Do not use `helm uninstall` alone**: it leaves the agents running in the cluster with nothing to clean them up.

- **Desktop app:** open the deck's **⋯** menu on the Dashboard, choose **Remove deck**, and confirm.
- **TUI:** attached to the deck, press `D` (**Remove deck**), then `Enter`.
- **Command line:** `dot-agent-deck remote remove <name> --uninstall`; `--yes` skips the question. It exits 0 when the deck is removed, 1 when it refused or failed, and 4 when the removal is incomplete or waits for you to remove the deck from its repository.

At the end it prints the commands a Substrate owner runs to finish. Keep them: they cannot be printed again. When the removal stops partway or something is left, see [When a deck was removed only in part](remote-kubernetes-troubleshooting.md#when-a-deck-was-removed-only-in-part).

An agent in a deck's pane is refused when it tries to remove or upgrade a deck in a cluster or to change its credentials, and is told to ask you.
