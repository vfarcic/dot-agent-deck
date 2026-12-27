# Start a Team from a Repository

DOT Deck (`dot-agent-deck`) starts a whole team of AI coding agents from a git repository on a deck installed in an [Agent Substrate](substrate.md) cluster. Every agent works in a sandbox and a clone of its own, and the agents hand their work over through branches that are new for each start. To begin, open **New agent** on such a deck (`Ctrl+n` in the TUI), choose **a team from the repository**, and press **Review**.

## From click to merged work

Before you start, commit a `.dot-agent-deck.toml` with an [orchestration](orchestration.md) to the repository, and install the deck with a [git credential](substrate-credentials.md) for the repository's host that may push.

1. Open **New agent** and give the **Repository** and, when it is not the default one, the **Branch**.
2. Under **Start**, choose **a team from the repository**. **Task** is what its orchestrator is told to do; leave it empty to tell it in its pane.
3. Press **Review**. It shows the commit, the team's branches, and each role with its command, its credentials and the files that decide what it may do. Read it to the end.
4. Press **Start** (`s`). Every agent starts at the commit you reviewed, even if the branch moves on meanwhile.
5. The orchestrator gives out tasks. Each worker fetches the orchestrator's branch, works on its own, and commits and pushes before it reports. The orchestrator merges that branch into its own and deletes it.
6. When the orchestrator says it is done, take its branch, which it names: open a pull request from it, or merge it yourself. DOT Deck never merges anything into the branch you started from.

## The team's branches

Each start makes one branch for the orchestrator, the **base branch**, and one for each worker. By default, a team called `build` with a role `coder` gets `deck/build/1a2b3c4d/base` and `deck/build/1a2b3c4d/coder`, where the third part is new for every start. A role that joins later gets a branch too, and in a team with [on-demand workers](orchestration-on-demand.md) each worker gets one when it starts, such as `deck/build/1a2b3c4d/coder-1`.

**To name them differently every time**, put the patterns in the repository's `.dot-agent-deck.toml`:

```toml
[[orchestrations]]
name = "build"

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

**When the branches cannot be created**, for example because the credential may not push, or because the repository already has a branch of that name, the orchestrator does not start: its badge reads `Substrate · start failed`, and its card or row and its pane say why, with what git answered. Fix that, close the team and start it again, which gives it new branches. If the connection was lost before the repository answered, the reason says that the deck could not confirm whether the branches were created: look for them in the repository.

**When you close the team**, the question lists the branches it created and the command that deletes them; in the TUI, `c` copies the whole command. They stay in the repository until you run it, so take the finished work first. Branches the deck could not confirm are named too, but not in the command: check whose they are before you delete them.

## What asks you again, and what is only listed

The first start of a team on a deck needs a person: **Start** approves it, for later starts too. After that, the review says **Trusted**, or what changed.

| Changed since | What happens |
| --- | --- |
| A role was added, or its agent, command or credentials changed | The deck asks you again |
| The folder it starts in, the agent's own settings, its MCP servers, or a script or launcher file (`devbox.json`, `package.json`) its command runs | The deck asks you again |
| Anything in the repository, when a role's command uses shell syntax (`&&`, `\|`, `$(…)`) or a program the deck does not know | The deck asks you again; the review marks such a role **Asks again** |
| A prompt, a description, when workers start, how long one may stay silent, the names of the branches | The team starts, and the change is listed |

To be asked less, give each role a plain command, such as `claude --model sonnet`, or put a longer one in a script in the repository.

**An agent cannot approve.** When an agent starts a team that needs an approval, the deck shows `1 approval waiting`: click it in the desktop app, or press `p` on the TUI's dashboard, and press **Approve** or **Deny** in the same review. The agent is told your answer.

**Revoke trust** (`r`), in the review, takes your approval back for the whole repository. Agents that run now carry on, but the team can start no further role, and nothing new starts until a person starts it again.

## Between tasks, and after a restart

**A worker keeps its sandbox and its clone between tasks**, one with `clear = true` too: its conversation starts fresh, and its next task is fetched into the same clone. Files an earlier task left uncommitted are still there. The worker is told to leave them out of its commits, and that it may move or delete one that is in the way.

**When the deck restarts**, the team keeps running, and each agent keeps its role, its task and its clone. The orchestrator may be told `a task may not have arrived`: that task was sent just before the restart and is not sent again, so the orchestrator checks and decides whether to repeat it. See [When the deck restarts](substrate.md#when-the-deck-restarts).

**What is not pushed is lost with its sandbox.** Closing an agent deletes its sandbox, so ask for a push before you close one that is still working.
