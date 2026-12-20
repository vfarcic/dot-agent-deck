# Connect to a Deck in a Kubernetes Cluster

A DOT Deck (`dot-agent-deck`) installed in a Kubernetes cluster runs its AI coding agents in [Agent Substrate](substrate.md), and you work with it from your own computer, in the TUI or the desktop app, through `kubectl port-forward`. Register the deck once with `dot-agent-deck remote add <name> --kubernetes --context <context> --namespace <namespace>`, then open it with `dot-agent-deck connect <name>` in a terminal, or choose it in the desktop app's **Daemon** selector.

## What you need

- **`kubectl` on your computer**, on your `PATH`. To use one elsewhere, set `DOT_AGENT_DECK_KUBECTL` to its path. DOT Deck has no Kubernetes client of its own: everything it asks the cluster goes through your `kubectl`, with your kubeconfig.
- **The deck, installed in the cluster.** `dot-agent-deck cluster-deck prepare --context <context> --namespace <namespace> --name <name> …` prepares its namespace and writes the chart's values, then prints the `helm` command that installs it ([Run Agents in Agent Substrate](substrate.md)). The `--name` given there is the name `remote add` looks for.
- **A kubeconfig context that reaches the deck's namespace** and may list its pods, read its Secrets and port-forward to its pod. Whoever installed the deck can tell you the context, the namespace and the name it was installed with.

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

## Open the deck from the TUI

```bash
dot-agent-deck connect team-deck
```

`dot-agent-deck connect` with no name opens the only deck you registered, or lists your ssh remotes and your decks in clusters and reads a number.

The TUI opens on the deck in the cluster, with its agents, as it does on a deck on your computer. It stays connected for as long as it runs; quitting the TUI closes the connection and leaves the deck and its agents running.

**Ctrl+C offers Detach and Cancel, and no Stop.** The cluster keeps the deck running, so no client stops or restarts it: Detach closes the TUI and leaves the deck and its agents running in the cluster.

## Open the deck from the desktop app

The **Daemon** selector lists every registered deck in a cluster after the ssh remotes, by its name; point at it to see its context and namespace, after `kubectl:`. Choose it to open it, or choose **All daemons** to see it beside your other decks. The app opens the connection when it needs it and keeps it open while the deck is shown.

The deck's menu offers no **Stop daemon** and no **Replace daemon**: its cluster keeps it running. Decks in clusters are added from a terminal with `dot-agent-deck remote add --kubernetes`; the app's **Add a deck** adds decks reached over ssh.

## When the connection fails

Both clients say what went wrong in the same words: the TUI on up to three lines of their own below its button bar, across the whole width (fewer in a small terminal, ending in `…` when the message is cut short), or before it starts when `connect` cannot open the deck; and the desktop app on the deck's banner, with **Reconnect**. **Reconnect** opens the deck afresh, reading its certificate and key from the cluster again, so it is also what to press after the deck's keys were replaced. Text that `kubectl` wrote is shown after `kubectl said:`, as plain text.

- **`kubectl was not found.`** Install `kubectl` and make sure it is on your `PATH`, or set `DOT_AGENT_DECK_KUBECTL` to its path, then connect again.
- **`The connection to <name> through kubectl port-forward ended: <reason>. DOT Deck is starting it again.`** The port-forward stopped, for example because the deck's pod restarted or your network dropped. DOT Deck starts it again on its own, waiting a little longer after each failed try, and the notice goes away once the deck answers.
- **`cannot open <name>: …`** names why, such as a context that does not exist or a pod that is not running. Fix what it names: check the context and namespace with `kubectl --context <context> --namespace <namespace> get pods`. When reading the deck's link Secret is what failed, DOT Deck says why in its own words (your account may not read it, it is not in that namespace, the cluster did not accept your credentials, or `kubectl` could not reach the cluster) and does not repeat what `kubectl` said about the Secret.
- **`… answered, but not as a deck in a cluster`**: the name or the id points at something other than a deck in a cluster. Check the registration with `dot-agent-deck remote list`.

## How the connection is protected

The connection from your computer to the deck is encrypted, and each end accepts only the other's own certificate, so a connection that reaches anything other than this deck is refused before a byte of your work crosses it. The certificate and key your computer presents are read from the cluster through `kubectl` each time the deck is opened and kept in memory only: DOT Deck writes neither to a file and puts neither on a command line.

The deck also checks, when it starts and on each connection check, whether its own account may request certificates from the cluster, which would let it pass as any part of Substrate. When it may, or when the check cannot be answered, the Substrate settings in both clients list the warning as a problem, without anyone running the check; [The connection check](substrate.md#the-connection-check) lists it with the other pieces.
