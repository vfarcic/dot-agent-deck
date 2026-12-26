# Restore an Agent

**Restore** brings an agent that DOT Deck (`dot-agent-deck`) left in [Interrupted work](interrupted-work.md) after a restart back with its conversation: the deck starts it again with its command, in the folder it was working in, and the agent continues the same conversation. Open Interrupted work (the banner on the desktop app's dashboard, or `I` in the TUI), select the item and press `s`, or run `dot-agent-deck interrupted restore <id> --only`. Most agents come back by themselves ([What comes back on its own](interrupted-work.md#what-comes-back-on-its-own)); this page is for the ones that did not.

## Restore, restore only, or start over

Restore is offered for an item with an agent: one you started, a unit, or an orchestration. For an item with several agents, the desktop app and the TUI ask about one agent at a time (choose Restore again for the next), while `interrupted restore <id>` restores every agent that can be restored, or the ones you name with `--agent`. Each comes back in its seat ([Teams after a restart](interrupted-work.md#teams-after-a-restart)).

- **Restore and continue**: the agent comes back and picks up where it stopped, first checking what already happened if its last turn was cut off.
- **Restore only**: the agent comes back and waits until you tell it to continue.
- **Start over in this worktree**: offered when the agent cannot be restored with its conversation. The deck starts its command again in the same folder as a new agent with no memory of the conversation. A dispatched unit gets its saved task again as its first message, and a dispatched team's lead gets its role and team with it; a team's worker and your own agent get no task. Read the branch before you let it repeat anything.

The agent appears under the same name, as a row on the desktop dashboard and a card in the TUI, and the item leaves the list once all its agents are back.

### What the restored agent is told

The deck sends a restored agent one message saying the deck restarted and resumed its session. After **Restore and continue** it asks the agent to check the current state (`git status`, `git log`, and whether anything was already pushed, opened or sent) and continue without repeating work; after **Restore only** it asks the agent to do nothing until you tell it to continue. A team member is also told its pane, role, who it reports to and what it still owes. A started-over agent gets no such message.

### Desktop app and TUI

Both clients use the same keys in the **Interrupted work** list (`I`):

| Key | Action |
|---|---|
| `s` | **Restore** the selected item: opens the question |
| `c` | **Restore and continue** |
| `o` | **Restore only** |
| `w` | **Start over in this worktree**, when offered |
| `Esc`, `q` or `n` | Leave without restoring |

The question names the agent, says why one can only start over, and warns `Its branch has an open pull request, which the agent may change.` when it found one. When the restore works the list closes; when it does not, the list says why ([When an agent is not restored](#when-an-agent-is-not-restored)). The desktop dialog also has a **Restore** button, and the question shows its choices and **Back** as buttons.

### From a shell

```bash
dot-agent-deck interrupted show <id>                              # the item's agents, and whether each can be restored
dot-agent-deck interrupted restore <id> --continue                # restore, and let it carry on
dot-agent-deck interrupted restore <id> --only                    # restore, and let it wait for you
dot-agent-deck interrupted start-over <id> --agent <attempt>      # start the agent's command again, without its conversation
```

| Option | Command | What it does |
|---|---|---|
| `--continue` / `--only` | `restore` | Restore and continue, or restore only; exactly one is needed |
| `--agent <attempt>` | `restore`, `start-over` | The agent to act on, with the id `interrupted show` lists; `start-over` needs it |
| `--dry-run` | `restore`, `start-over` | Say what would happen, start nothing |
| `--yes` | `restore`, `start-over` | Do not ask; needed without a terminal |

Exit status: 0 done, 1 refused or failed, 2 the running daemon cannot restore, 3 no deck daemon is running.

### Which agents can be restored

| Agent | Restored with its conversation | What is missing |
|---|---|---|
| Claude Code | Yes | — |
| Codex | Yes | — |
| OpenCode | Yes, OpenCode 2 in its full interface | Not `opencode mini`, `opencode run`, or OpenCode on its shared background service: start it with `--standalone`, or run `opencode service set disabled true` |
| Pi | Yes | — |
| Devin | Not yet | Start over is offered |
| Antigravity | Yes | — |
| A plain shell, including an agent you ran in it | No | Start over is offered |

An agent started through a script or a command such as `devbox run`, which starts the agent by its name, is restored by running that command again. These launches cannot be restored, whichever agent it is, and are offered Start over instead:

- a command that calls the agent by its full path, such as `/usr/local/bin/claude`;
- a script that sets its own `PATH`, or a wrapper that drops the arguments it is given;
- a wrapper that starts the agent with a different home or configuration folder;
- native Windows.

### Warned while it runs

When the deck can tell an agent was started in a way a restore cannot use, its row on the desktop dashboard, its pane header and its card in the TUI say so while it runs:

> Won't come back after a restart: it was started outside the deck's launcher.

It warns when your command or script calls the agent by its full path, replaces `PATH`, or puts a folder holding the agent in front of the others on `PATH`, and when the deck program that put its folder on `PATH` is gone. It cannot see a wrapper that drops arguments or changes the agent's home, so an agent without the warning is not guaranteed to come back. To clear the warning, exit the agent and start it again by its name, without changing `PATH` first.

### Things to know

- **A restored unit reports only to the agent that dispatched it.** If that agent is gone, the report is kept and listed with the unit in Interrupted work.
- **Claude Code may ask for permissions again** after a restore, even when started to skip them. Answer them in its pane.
- **Antigravity is restored with a debug log**: the deck empties the file your command names with `--log-file` (or uses one of its own) before the restore, as Antigravity does when it starts.
- **A prompt on the agent's command line is sent again**, such as `claude "fix the login tests"`.
- **The old agent must be gone.** The deck restores only when it can confirm the stopped agent is no longer running, so two copies do not write to one conversation.
- **The deck checks again when you choose**: the worktree must still be there and no newer agent may work in the folder. Start over is refused while the branch has an open pull request.
- **Start over must start a new conversation.** A command with `--continue`, `--resume` or `codex resume` is refused for Start over; remove that option, or restore instead.
- **One at a time.** While one restore or start-over is starting its agent, another is refused with `Refused: another restore or start over is in progress. …`.

### When an agent asks you something first

Claude Code and Codex can ask a question before a conversation starts: whether to trust the folder and, in Codex, whether to update or to trust its hooks. A restored or started-over agent that asks one keeps running until you answer, however long that takes, and the deck goes on with the other agents meanwhile.

The TUI, the desktop app and `interrupted restore` answer `Started <agent>, and it is waiting for your answer in its pane, …`. Open its pane and answer. The deck then finishes bringing it back: it gets its message about the restart, and once all of its item's agents are back the item leaves Interrupted work.

- Until then the item stays listed, and its details say `Started again, and waiting for your answer in its pane.` So do `interrupted show` and `daemon status`, and after a deck restart the notice names the agent. The item cannot be restored, dismissed or reclaimed while it waits.
- If you say no, exit the agent, close its pane or stop the deck instead, nothing was sent to it, and the item offers what it offered before.
- Other agents are not recognised when they ask something as they start: one that does not reach its conversation in 30 seconds is stopped and reported as not restored.

### When an agent is not restored

When a check fails the deck starts nothing, and when the agent it started did not come back in its conversation it stops it before sending it anything. The answer says why:

| What it says | What to do |
|---|---|
| The agent cannot be restored with its conversation yet | Use **Start over in this worktree**. |
| The deck does not know which conversation the agent was in | Use Start over. |
| The deck tried to restore the agent's conversation and could not | Use Start over, or dismiss the item. |
| The agent asked you something as it started, such as whether to trust its folder, and ended before its conversation came back | Try again, and answer the question in its pane ([When an agent asks you something first](#when-an-agent-asks-you-something-first)). |
| The deck has no record of how the agent was started, or which folder it ran in | Dismiss the item, and start the agent yourself in its folder. |
| The deck cannot confirm the old agent has stopped | Use Start over, or dismiss the item. |
| The old agent is still running, or another agent is in this conversation now | Stop that agent, then restore again. |
| The agent's folder was moved, is gone, or others can write to it (`Refused: the agent's folder was moved away, or its path now leads to a different folder.`) | Move the folder or symlink back, or remove others' write access; otherwise dismiss the item and start the agent yourself. |
| Newer work is running in this agent's folder | Stop that agent first, then try again. |
| Its branch has an open pull request | Restore with the conversation instead, or close the pull request first. |
| The agent came back without its conversation | Check the launches listed in [Which agents can be restored](#which-agents-can-be-restored), and use Start over. |
| The agent's command reopens an earlier conversation | Start the agent yourself without that option. |
| The deck could not confirm that the agent started a new conversation | Start the agent yourself, or dismiss the item. |
| The deck could not confirm that all of it stopped | Find and stop that agent's processes, then try again. |
| The unit's saved task is not there, or cannot be read safely | Check the worktree's `.dot-agent-deck` folder, or start the agent yourself and give it the task. |
| The orchestration of a dispatched team's lead is gone from its `.dot-agent-deck.toml`, or its text there is not approved | [Approve the orchestration](project-trust.md), then try again. |
| The worktree is no longer there | Dismiss the item. |
| The restart did not stop this agent | Read the report, then dismiss the item. |
| An older version of the deck started this team member without recording its role, so it cannot come back in its team. | Reclaim or dismiss it, and start the orchestration again. |
| Already being restored, another restore is in progress, or too many restores are waiting | Wait, then try again. |
| The deck could not start the agent, give it its restart note or saved task, or record it | Try again; the item is still listed. If it repeats, check the deck's state folder has free space and read the [deck log](troubleshooting.md#enabling-debug-logs). |
| The deck daemon was restarted or replaced while you were answering | Run the command again. |

Reclaiming a worktree, dismissing an item and the list's other keys are on [Interrupted Work](interrupted-work.md).
