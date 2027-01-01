# Troubleshoot a Deck in a Cluster

What to do when a DOT Deck (`dot-agent-deck`) in a Kubernetes cluster, or an AI coding agent on it, does not work: an agent that did not start or ran out of memory, a blocked site, a lost connection, a deck that is not ready or was removed only in part. Start with the reason on the agent's card (its row in the desktop app), then run `dot-agent-deck substrate test --deck <name>` and `dot-agent-deck cluster-deck verify` from your computer.

[Run a Deck in a Kubernetes Cluster](remote-kubernetes.md) has the setup, and [What an agent's badge says](substrate.md#what-an-agents-badge-says) lists the badges.

## Read the deck's log

The deck writes its log where `kubectl` can read it. Get the deck's id from `dot-agent-deck remote list --discover --context <context>`, then:

```bash
kubectl --context prod --namespace agent-decks logs dot-agent-deck-<id>-0
kubectl --context prod --namespace agent-decks logs dot-agent-deck-<id>-0 --previous   # before its last restart
```

This is the full log. The deck keeps no copy of it on its volume, so it goes back as far as the cluster keeps a pod's output. DOT Deck hides what looks like a credential in the agents' reports it logs. Anyone who may read the pod's logs can read this one.

## When an agent does not start

The agent stays on the deck with the badge `Substrate · start failed`. Its card or row (`Did not start:`) and its pane's last line say why, also after a restart of the deck, until you close it.

| The reason | What to do |
| --- | --- |
| `the cluster has no room for the agent` | Close agents you do not need, choose a smaller **CPU** or **Memory**, or have the cluster's administrator add workers. You can also ask a dispatcher that already runs to start the work, and to try again if there is no room. The deck does not tell you when there is room. |
| The clone failed, with git's answer | Check the URL and the branch, that the agent may [reach the host](substrate-credentials.md#what-an-agent-can-reach), and that a private repository has a git credential. |
| The team's branches could not be created | The git credential may not push, or a branch of that name exists. |
| The image's `dot-agent-deck` cannot talk to this deck | Build [your own image](substrate.md#use-an-image-of-your-own) again for the deck's version. |
| `the agent's actor crashed while starting`, with what the cluster answered | Usually the image: check its name and digest, and that the cluster's nodes may [pull it](substrate.md#use-an-image-of-your-own). An image of your own must also hold the deck's program. |
| `the agent's actor did not start within 300s` | The image may be large or its registry slow. Start again: a node that has the image by then starts it sooner. |
| A setting is not valid | Correct the setting it names. |

Then press **Start again** on its row or in its pane in the desktop app, or `t` on its card in the TUI. **New agent** opens filled in with what you gave it, so you can change something first. **Start** closes the agent that did not start and starts the new one. If the new start is refused, nothing was closed: press **Start** again.

**For a team**, **Start again** is on the orchestrator, and closes and starts the whole team. A worker that did not start alone, or a unit that an agent dispatched, has no **Start again**: its orchestrator or dispatcher is told why, and can start it again once there is room or with a smaller size.

## When an agent ran out of memory

The cluster stops an agent that uses more memory than its sandbox has. Its badge reads `Substrate · out of memory`, and its card or row says `Stopped: it used more than its 8Gi of memory. What it had not pushed is lost.`

**Start again larger**, on its row or in its pane in the desktop app, or `t` on its card in the TUI, opens **New agent** with twice the memory, which you can change. The new agent starts from what was pushed. It is offered for an agent or a dispatcher that you started. For a team's worker or a dispatched agent, the orchestrator or the dispatcher is told instead. If the orchestrator itself was stopped, have its workers push before you close the team.

**Before that happens**, the card and the pane show what an agent uses, such as `Using 1.3 CPU, 6.1Gi of 8Gi`, and from nine tenths of its memory on `close to its limit`. A running agent keeps its size, so have it push its work, then start a new one with more memory.

## When an agent ended or the deck lost it

An agent that ended without being closed stays listed, takes no input, and holds its share of the cluster until you close it:

- **`Substrate · ended`**: it exited by itself.
- **`Substrate · link lost`**: the deck lost it, for example because its sandbox restarted, or because a newer DOT Deck cannot talk to its image. In that last case, going back to the DOT Deck version that started it can take it back with its work.

Its card or row says whether its sandbox was kept. Nothing can read a kept sandbox's files, so close the agent and start a new one from what was pushed. A sandbox that failed or that somebody deleted is gone, with what was not pushed.

## When a site is blocked

`Blocked: pypi.org` on a card or row means the agent looked up a site it may not reach. Allow it there or with `dot-agent-deck substrate allow`: [When an agent is blocked](substrate-credentials.md#when-an-agent-is-blocked).

## When an agent does not wake

`Substrate · wake failed` means the deck could not wake a sleeping agent; its pane's last line says why, often that the cluster has no room. Close another agent, then type in the pane to try again. Mail for it tries again on its own.

## When messages wait for an agent

Its card, or its tile in the desktop app, says why: the deck is still starting it, reconnecting to it or waking it, or could not wake it. It gets its messages once the deck reaches it. To see why messages waited earlier, look in the deck's log, where `cause=` names the reason:

```bash
kubectl --context prod --namespace agent-decks logs dot-agent-deck-<id>-0 | grep 'doorbell hold'
```

[Why a message is waiting](orchestration-delivery.md#why-a-message-is-waiting) lists the other reasons. An agent in a cluster whose input box you typed into waits for a prompt from you, as the deck cannot check its box.

## When a deck is not ready

The deck says which lines of its [connection check](substrate.md#the-connection-check) do not pass, and what to do about each.

- **Waiting for the Substrate owner's step**: run `dot-agent-deck cluster-deck owner-commands --context <context> --namespace <namespace> --name <name>` and have a Substrate owner run what it prints. The deck checks again on its own.
- **The deck's pod does not run**: `dot-agent-deck cluster-deck verify` with the same options says why.
- **`This deck's saved state was written by a newer DOT Deck. Upgrade the deck again.`**: do that.

## When the connection fails

Both clients use the same words: the TUI below its button bar, or before it starts, and the desktop app on the deck's banner, with **Reconnect**.

- **`kubectl was not found.`** Install `kubectl` on your `PATH`, or set `DOT_AGENT_DECK_KUBECTL` to its path, then connect again.
- **`The connection to <name> through kubectl port-forward ended: <reason>. DOT Deck is starting it again.`** The deck's pod restarted or your network dropped. The notice goes away once the deck answers. Your agents keep working meanwhile.
- **`cannot open <name>: …`** names why, such as a context that does not exist. Check with `kubectl --context <context> --namespace <namespace> get pods`.
- **`… answered, but not as a deck in a cluster`**: the name or id points at something else. Check it with `dot-agent-deck remote list`.
- **`the socket path <path> is too long`**: set `XDG_RUNTIME_DIR` to a shorter directory that only you can use, such as `/run/user/<your user id>`.

If the deck's connection keys were replaced, press **Reconnect**, or connect again in the TUI.

## When an upgrade or a credentials change is refused

Both clients say `<name> was not changed` and why:

- **`helm` was not found**: install `helm` 3.14 or later on this computer.
- **Access was denied**: ask the cluster's administrator for permission to read Secrets in the deck's namespace.
- **The Helm release is not this deck's**: make the change the way the deck was installed.
- **The deck was installed by Argo CD, Flux or a plain render**: make the change there.
- **Helm refuses because the deck was changed with `kubectl`**: the message names the field, and for a label or an annotation the command that undoes the change. Run it, then try again.

## When a deck was removed only in part

Run the removal again: it carries on from where it stopped. The message says what was found:

- **Removal is incomplete**: each thing the deck could not delete is listed with why and the command that deletes it. The deck stays installed until nothing is left.
- **A deck installed from a repository** (Argo CD, Flux or a plain render): its agents are deleted, but it is not uninstalled. Remove it from that repository, then run the removal again to delete its keys and this computer's entry.
- **The deck's answer was lost**: it may have deleted some or all of its agents.
- **The Helm release is not this deck's, or the removal did not reach the deck**: nothing was removed. The message gives the commands to remove it by hand.
- **The deck is no longer in the cluster**, for example after `helm uninstall`: its keys and this entry are deleted, and the message gives the commands a Substrate owner runs to find and delete its sandboxes.

**When the deck's atespace holds a sandbox the deck did not make**, such as another deck's, that sandbox and the agent templates stay, and the result names each with the command that deletes it. If another deck uses them, leave them, and leave out steps 2 and 4 of the Substrate owner's commands, which are for the whole atespace.

To look for sandboxes yourself, run `kubectl ate get actors -a <atespace>`, and delete one with `kubectl ate delete actor <name> -a <atespace>`. The atespace is in the deck's Substrate settings.

## When the deck names sandboxes that are not in its list

Once an hour the deck looks for sandboxes that no agent of its list uses, and names them on a `Problem:` line of its Substrate settings:

- **Its own** are deleted about an hour later, with any work in them that was not pushed. If the list is wrong, [put the right one back](#put-the-list-of-agents-back) before then.
- **Those it did not make** are only named, with the command that deletes them. A deck whose storage was lost leaves such sandboxes behind. Delete them once nothing uses them, and give each deck an atespace of its own.

If the deck cannot read its list when it starts, it does not start and names the file. Moving that file away lets it start without those agents; their sandboxes are deleted after the deck's next restart unless you put the list back.

### Put the list of agents back

The list is the file `actor-map.json` on the deck's volume. Stop the deck, put the right file back and start the deck, in that order, because a running deck writes the file again. **Do not uninstall the deck to stop it**: that deletes its volume.

1. Stop the deck. If a GitOps tool manages it, pause that tool first. The agents keep running.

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

3. Put the list back, from a copy on the volume or on your computer:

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
