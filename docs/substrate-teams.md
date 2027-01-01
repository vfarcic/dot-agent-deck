# Start a Team from a Repository

DOT Deck (`dot-agent-deck`) starts a whole team of AI coding agents from a git repository on a deck [in a Kubernetes cluster](remote-kubernetes.md). Every agent works in a sandbox and a clone of its own, and the agents hand their work over through branches that are new for each start. To begin, open **New agent** on such a deck (`Ctrl+n` in the TUI), choose **a team from the repository**, and press **Review**.

## From click to merged work

Before you start, commit a `.dot-agent-deck.toml` with an [orchestration](orchestration.md) to the repository, and install the deck with a [git credential](substrate-credentials.md) for the repository's host that may push.

1. Open **New agent** and give the **Repository** and, when it is not the default one, the **Branch**.
2. Under **Start**, choose **a team from the repository**. **Task** is what its orchestrator is told to do; leave it empty to tell it in its pane.
3. Press **Review**. It shows the commit, the team's branches, and each role with its command, its credentials and the files that decide what it may do. Read it to the end.
4. Press **Start** (`s`). Every agent starts at the commit you reviewed, even if the branch moves on meanwhile.
5. The orchestrator gives out tasks. Each worker fetches the orchestrator's branch, works on its own, and commits and pushes before it reports. The orchestrator merges that branch into its own and deletes it.
6. When the orchestrator says it is done, take its branch, which it names: open a pull request from it, or merge it yourself. DOT Deck never merges anything into the branch you started from.

## The team's branches

Each start makes one branch for the orchestrator, the **base branch**, and one for each worker. By default, a team called `build` gets `deck/build/1a2b3c4d/base`, where the third part is new for every start. With [on-demand workers](orchestration-on-demand.md), the recommended setting, each worker gets its branch when it starts, such as `deck/build/1a2b3c4d/coder-1` for the first `coder`. Without them, each role gets one when the team starts, such as `deck/build/1a2b3c4d/coder`, and so does a role that joins later.

**To name them differently every time**, put the patterns in the repository's `.dot-agent-deck.toml`:

```toml
[[orchestrations]]
name = "build"
on_demand = true

[orchestrations.branches]
base = "team/{run}/main"
role = "team/{run}/{role}"
```

**To name them differently once**, press **Advanced** (`b`) in the review, change **Base branch** or **Worker branches**, and press **Use**. The review then shows the new names.

| In a pattern | Becomes |
| --- | --- |
| `{run}` | Letters and digits that are new for every start. Both patterns need it. |
| `{role}` | The worker's name. `role` needs it, and `base` cannot have it. |
| `{orchestration}` | The team's name. |

A name can hold letters, digits, `.`, `_`, `-` and `/`; anything else in a team's or a role's name becomes `-`. A pattern that breaks a rule, or gives two agents the same branch, is refused with the rule it breaks. So is a worker that joins later under a name that gives it another's branch.

**When the branches cannot be created**, for example because the credential may not push, or because the repository already has a branch of that name, the orchestrator does not start: its badge reads `Substrate · start failed`, and its card or row and its pane say why, with what git answered. Fix that and press **Start again** on the orchestrator (`t` in the TUI), which closes the team and starts it with new branches ([When an agent does not start](remote-kubernetes-troubleshooting.md#when-an-agent-does-not-start)). If the connection was lost before the repository answered, the reason says that the deck could not confirm whether the branches were created: look for them in the repository.

**When you close the team**, the question gives the command that deletes its branches, one line for each; in the TUI, `c` copies the whole command. They stay in the repository until you run it, so take the finished work from the base branch first. Some may be gone already, such as a worker's that was merged; the command works all the same.

## How big each sandbox is

Every agent's sandbox has a number of CPUs and an amount of memory. Without anything else, both are the deck's default, from its [settings](substrate.md#the-settings). To give a role more every time, name a size in the repository's `.dot-agent-deck.toml`:

```toml
[[orchestrations.roles]]
name = "coder"
command = "claude --model sonnet"
size = { cpu = 4, memory = "16Gi" }
```

To change it for one start, fill in **CPU** or **Memory** in **New agent**: for a team, what you type there is for **each agent**, not for the team together. The review shows each role's size and who named it, such as `4 CPU (from the project file), 8Gi memory (the deck's default)`, and so does the running agent: in its pane's header in the desktop app, and on its card in the TUI when there is room.

When more than one names a number, the first of these counts, for CPU and memory each on its own:

1. you, in **New agent**;
2. the team's orchestrator, as it starts a worker: `dot-agent-deck delegate --to coder --task '…' --memory 32Gi`;
3. the agent that [dispatched](#let-an-agent-dispatch-work) the team;
4. the role's `size` in the project file;
5. the deck's default.

Write CPUs as `2` or `500m`, and memory as `8Gi` or `512Mi`. DOT Deck sets no maximum; a sandbox too big for the cluster [does not start](remote-kubernetes-troubleshooting.md#when-an-agent-does-not-start), and its pane says why. A running agent keeps its size, so close it and start a new one to change it; [what it uses of it](remote-kubernetes-troubleshooting.md#when-an-agent-ran-out-of-memory) is shown beside it. A changed `size` is listed in the review and does not ask you again.

## An image for one role

A role that needs other tools than the rest of the team, such as a compiler, can run in an image of its own. [Build it from the deck's image](substrate.md#use-an-image-of-your-own), push it, and name it with its digest in the repository's `.dot-agent-deck.toml`:

```toml
[[orchestrations.roles]]
name = "coder"
command = "claude --model sonnet"
image = "registry.example.com/acme/tools@sha256:1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e0f1a2b"
```

To change it for one start, fill in **Image** in **New agent**; for a team, that is the image of **each agent**. The first in [the list above](#how-big-each-sandbox-is) that names an image counts here too. The review shows each role's image in full and who named it. When you start a role with another image than its project file names, the review shows the project file's too, because you approve that one as well. A running agent whose image is not the deck's shows it in short, such as `Image: tools@sha256:1a2b3c4d5e6f… (from the project file)`: in its pane's header in the desktop app, and on its card in the TUI when there is room.

**A new or changed `image` in the project file asks you again**, because everything the role runs comes from its image. Approve only an image you trust as you trust the deck's own.

**An agent may name only an image you already chose**: the deck's, or one you approved with that repository. It adds `--image` to `dispatch` or `delegate`; any other image is refused, and the refusal lists the ones it may use.

The deck checks no image before a start. When the cluster's nodes cannot pull it, or it does not hold what an agent needs, the agent [does not start](remote-kubernetes-troubleshooting.md#when-an-agent-does-not-start), and its pane says why.

## Let an agent dispatch work

A **dispatcher** is an agent you talk to that starts other work when you ask it to ([Dispatcher Mode](dispatcher-mode.md)). On a deck in a cluster, every unit it starts gets sandboxes and a clone of its own.

1. Open **New agent**, give the **Repository**, and under **Start** choose **a dispatcher**. Give its **Command**, such as `claude`, then press **Review** and **Start**.
2. Ask it to start something: *"Start a team on the login timeout bug, with 16Gi of memory."* It asks you whether you want one agent or one of the repository's teams, and runs `dot-agent-deck dispatch`.
3. The first time, the deck shows `1 approval waiting`. Open it, read what would run, and press **Approve**. The dispatcher is told, and starts the unit. Later units that run the same start without asking, until something in [the list below](#what-asks-you-again-and-what-is-only-listed) changes.
4. The dispatcher tells you which repository the unit was started from, its size, and the branch its work goes to: `deck/<name>/<run>` for one agent, the base branch for a team. The `<name>` is the one the dispatcher gave the unit: up to 80 letters (a–z), digits, spaces, `-`, `_` and `.`.
5. When the unit is done, its report arrives in the dispatcher's conversation. Take the work from the branch it names.
6. Ask the dispatcher to close the unit, or close it yourself. That deletes its sandboxes with everything not pushed, and the answer gives the command that deletes the branches it may have left.

Any agent on the deck can dispatch, also one that was dispatched itself, and each such start needs an approval in the same way. Closing a unit does not close the units it started.

```bash
dot-agent-deck dispatch login-bug --repo https://github.com/acme/widgets --branch main --single --task-file task.md --cpu 2 --memory 8Gi
dot-agent-deck dispatch login-bug --repo https://github.com/acme/widgets --orchestration build --task-file task.md
dot-agent-deck dispatch --list-targets --repo https://github.com/acme/widgets
```

`--repo` is needed every time, and `--dir` is refused, as the deck has no folders to work in. What `--list-targets` finds arrives as a message to the agent that asked. A unit starts from what is **pushed** to the branch, so push first what it needs. A report longer than 4,000 characters is cut; the unit is told to keep it shorter, and to push anything longer.

## What asks you again, and what is only listed

The first start of a team on a deck needs a person: **Start** approves it, for later starts too. After that, the review says **Trusted**, or what changed.

| Changed since | What happens |
| --- | --- |
| A role was added, or its agent, command, image or credentials changed | The deck asks you again |
| The folder it starts in, the agent's own settings, its MCP servers, or a script or launcher file (`devbox.json`, `package.json`) its command runs | The deck asks you again |
| Anything in the repository, when a role's command uses shell syntax (`&&`, `\|`, `$(…)`) or a program the deck does not know | The deck asks you again; the review marks such a role **Asks again** |
| A prompt, a description, when workers start, how long one may stay silent, the names of the branches | The team starts, and the change is listed |

To be asked less, give each role a plain command, such as `claude --model sonnet`, or put a longer one in a script in the repository. What such a script or launcher file reads or runs in turn is not checked, so look at those files yourself.

**An agent cannot approve.** When an agent starts a team that needs an approval, the deck shows `1 approval waiting`: click it in the desktop app, or press `p` on the TUI's dashboard, and press **Approve** or **Deny** in the same review. Approving closes the review with no further message. The agent is told your answer.

**A team that runs keeps the version it was approved with.** Approving a newer one does not stop it: its workers, new ones included, go on starting from the version the team started with, and the next start of the team gets the newer one.

**Revoke trust** (`r`), in the review, takes your approval back for the whole repository. Agents that run now carry on, and so does a start that is already under way: an agent whose sandbox is still being prepared starts too, so close it if you do not want it. The team can start no further role, and nothing new starts until a person starts it again.

## Between tasks, and after a restart

**A worker keeps its sandbox and its clone between tasks**, one with `clear = true` too: its conversation starts fresh, and its next task is fetched into the same clone. With on-demand workers, a follow-up sent to a running worker, such as `coder-1`, continues its conversation in the same clone, and a task sent to the role `coder` starts a new worker with a sandbox and a clone of its own. Files an earlier task left uncommitted are still there. The worker is told to leave them out of its commits, and, when they are in the way, to set them aside with `git stash push -u`, to say so in its report, and never to delete them. `git stash list` in its clone shows them.

**When the deck restarts**, the team keeps running, and each agent keeps its role, its task and its clone. The orchestrator may be told `a task may not have arrived`: that task was sent just before the restart and is not sent again, so the orchestrator checks and decides whether to repeat it. See [When the deck restarts](substrate.md#when-the-deck-restarts).

**What is not pushed is lost with its sandbox.** Closing an agent deletes its sandbox, so ask for a push before you close one that is still working.
