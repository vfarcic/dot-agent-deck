# Restore an Agent

**Restore** brings an agent that DOT Deck (`dot-agent-deck`) left in [Interrupted work](interrupted-work.md) after a restart back with its conversation: the deck starts the agent again with the command it was started with, in the folder it was working in, and the agent continues the same conversation instead of starting a blank one. Open Interrupted work (on the desktop app's dashboard, or `I` in the TUI), select the item and press `s`, or run `dot-agent-deck interrupted restore <id> --only`. Most agents, teams included, come back by themselves after a restart ([What comes back on its own](interrupted-work.md#what-comes-back-on-its-own)); this page is for the ones that did not.

## Restore, restore only, or start over

Restore is offered for an item with an agent to restore: an agent you started yourself, a unit, or an orchestration. An item with several agents, such as an orchestration, lists them in its details with what they were (name, role, folder), and in the desktop app and the TUI Restore asks about one of them at a time, the first one that can still be restored or started over; choose Restore again for the next. From a shell, `interrupted restore <id>` restores every agent of the item that can be restored, or only the ones you name with `--agent`. Each comes back in its seat, as after a restart ([Teams after a restart](interrupted-work.md#teams-after-a-restart)). An item that lists no agent offers no Restore, and asking by voice answers `This item lists no agent to restore.`

The desktop app and the TUI ask before restoring, and from a shell you choose with an option:

- **Restore and continue**: the agent comes back and picks up where it stopped. If its last turn was cut off, it first checks what already happened, then carries on without doing it again.
- **Restore only**: the agent comes back and waits until you tell it to continue.
- **Start over in this worktree**: offered instead when the agent cannot be restored with its conversation ([Which agents can be restored](#which-agents-can-be-restored)). The deck starts the agent's command again in the same folder as a new agent with no memory of the earlier conversation. A dispatched unit is given its saved task again as its first message; an agent you started yourself is started with no task. The work already committed in the worktree is still there, so read the branch before you let it repeat anything.

The restored agent appears as a new agent under the same name, a row on the desktop app's dashboard and a card in the TUI, and the item leaves the list. A started-over agent appears the same way. When a pane ran more than one agent before the restart, the item lists each of them and stays listed until all are back; the agents already back say `The deck already brought this agent back.`

### What the restored agent is told

As soon as the agent is back in its conversation, the deck sends it one message saying that the deck restarted and resumed its session:

- After **Restore and continue**, the message tells the agent that its previous turn may have been cut off. It asks the agent to check the current state first (`git status`, `git log`, and whether anything was already pushed, opened or sent), then continue from where it stopped without repeating what already happened, and to do nothing and wait for the next message if its previous turn had finished.
- After **Restore only**, the message tells the agent the same, but asks it to do nothing until you tell it to continue, and to check the current state when you do.

A started-over agent gets no such message: it has no earlier conversation to be told about.

A restored member of an orchestration or a dispatched unit is also told its new pane, its role, who it reports to and what it still owes ([Teams after a restart](interrupted-work.md#teams-after-a-restart)).

### Desktop app and TUI

The desktop app and the TUI use the same words and the same keys. Open the **Interrupted work** list (`I`), select the item, and:

| Key | Action |
|---|---|
| `s` | **Restore** the selected item, in the list or in its details: opens the question |
| `c` | In the question, **Restore and continue** |
| `o` | In the question, **Restore only** |
| `w` | In the question, **Start over in this worktree**, when it is offered |
| `Esc`, `q` or `n` | Leave the question without restoring anything |

The question names the agent, and for an agent that can only start over it says why. An item's details list each of its agents with whether it can be restored, and the question also says `Its branch has an open pull request, which the agent may change.` when the list found an open pull request on the item's branch. While a restore is starting the agent, the question stays on screen and takes no other choice. When the restore works, the list closes and the restored agent is on the dashboard; when it does not, the list says why ([When an agent is not restored](#when-an-agent-is-not-restored)). If the daemon is from a version that cannot restore agents, the client says so and restores nothing.

In the desktop app the dialog also has a **Restore** button, in the list and in an item's details, and the question shows **Restore and continue**, **Restore only**, **Start over in this worktree** (when it is offered) and **Back** as buttons. With several daemons, the agent comes back on the daemon whose dialog you used.

By voice ([Voice Control](desktop/voice-commands.md#interrupted-work)), say **"restore the agent"**, **"bring back fix-login"** or **"resume fix-login's conversation"** to open the question for that item. The choice itself is made on screen, since each starts an agent that spends credits and may push or send.

### From a shell

```bash
dot-agent-deck interrupted show <id>                              # the item's agents, and whether each can be restored
dot-agent-deck interrupted restore <id> --continue                # restore, and let it carry on
dot-agent-deck interrupted restore <id> --only                    # restore, and let it wait for you
dot-agent-deck interrupted start-over <id> --agent <attempt>      # start the agent's command again, without its conversation
```

`interrupted show` lists each of the item's agents with the id to pass to `--agent`, and says whether it can be restored, can only be started over, or neither, and why.

| Option | Command | What it does |
|---|---|---|
| `--continue` | `restore` | Restore and continue. `restore` needs exactly one of `--continue` and `--only` |
| `--only` | `restore` | Restore only |
| `--agent <attempt>` | `restore`, `start-over` | The agent to act on. Without it, `restore` acts on each agent of the item that can be restored; `start-over` needs it |
| `--dry-run` | `restore`, `start-over` | Say what would happen, and start nothing. When the item's branch has an open pull request, it also says `Its branch has an open pull request, which the agent may change.` |
| `--yes` | `restore`, `start-over` | Act without asking. Without a terminal to ask on, it is needed. On a terminal, the question names an open pull request on the item's branch, as `--dry-run` does |

The exit statuses are those of the other `interrupted` commands ([Interrupted Work → From a shell](interrupted-work.md#from-a-shell)): 0 done, 1 refused or failed, 2 when the running daemon cannot restore, 3 when no deck daemon is running.

### Which agents can be restored

| Agent | Restored with its conversation | What is missing |
|---|---|---|
| Claude Code | Yes | — |
| Codex | Yes | — |
| OpenCode | Yes, OpenCode 2 in its full interface | Not `opencode mini` or `opencode run`. An OpenCode 2 on its shared background service is not restored either, since the deck does not hear which conversation it is in: start it with `--standalone`, or turn the service off with `opencode service set disabled true`. Start over is offered for those |
| Pi | Yes | — |
| Devin | Not yet | It is not yet confirmed that the conversation the deck hears about is the one Devin can resume. Start over is offered |
| Antigravity | Yes | — |
| A pane started without an agent, such as a plain shell, including an agent you ran in it | No | There is no conversation to restore. Start over is offered |

An agent started through a script of yours or a command such as `devbox run`, which then starts the agent by its name, is restored the same way: the deck runs that same command again.

Some ways of starting an agent cannot be restored, whichever agent it is. The deck then stops the agent it started before sending it anything, and the item stays listed with Start over offered:

- a command that calls the agent by its full path, such as `/usr/local/bin/claude`, rather than by its name;
- a script that sets its own `PATH` before it starts the agent, or a wrapper that drops the arguments it is given;
- a wrapper that starts the agent with a different home or configuration folder than it had, so the agent cannot find its conversation;
- native Windows, which the deck does not run on.

### Warned while it runs

For some of those launches you do not have to wait for a restart to find out. When an agent starts and the deck can tell it was not started the way a restore needs, its row on the desktop app's dashboard and the header of its pane when you open it say so while it runs, and so does its card in the TUI, with the same words:

> Won't come back after a restart: it was started outside the deck's launcher.

The deck can tell, and warns, when your command or a script it runs:

- calls the agent by its full path, such as `/usr/local/bin/claude`;
- replaces `PATH` before it starts the agent, so the deck's folder is no longer on it (adding a folder to the end of `PATH` keeps it, and is not warned);
- puts a folder holding the agent in front of the others on `PATH`, such as `export PATH=/opt/claude/bin:$PATH` before running `claude`.

The agent is also warned when you start it by name but the deck program that put its folder on `PATH` is no longer there, for example a development build you deleted while its daemon still runs.

The deck cannot tell, and does not warn, when a wrapper drops the arguments it is given, when a wrapper starts the agent with a different home or configuration folder, or when the agent is set up to send the deck no reports. So an agent without the warning is not promised to come back; [When an agent is not restored](#when-an-agent-is-not-restored) says what happened when one does not.

Before a restart, the deck says a warned agent `will not come back`, followed by `It was started outside the deck's launcher.` A stop is refused while it runs, as it is for any agent that would not come back with its conversation. After the restart it stays listed in Interrupted work, and the restart notice names it under `Not brought back` with that reason.

Each agent you start in a pane is checked on its own: if you exit an agent in a shell pane and start another one there, the new one gets its own warning, or none. The warning clears when the deck learns that the agent exited, or when the next agent started in that pane reports to the deck. Pi does not tell the deck it exited, so a Pi started again in the same pane in the same conversation keeps the earlier warning, or its absence. It is shown only for an agent the deck could restore with its conversation: not for Devin or a plain shell, and not on Windows. An agent the deck brought back or started over is not warned, and neither is one that was already running before the daemon restarted, or one started by a deck version without this check. To clear the warning, exit the agent and start it again by its name, without changing `PATH` first.

### Things to know

- **A restored unit reports only to the agent that dispatched it.** When that agent did not come back, for example because you closed it, the unit's report is kept and listed with the unit in Interrupted work rather than given to another agent. Read it there, and tell whoever needs to know.
- **Claude Code may ask for permissions it did not ask for before.** An agent started to skip permission prompts can ask for them again after it is restored. Answer them in its pane.
- **Antigravity is restored with a debug log.** To confirm that Antigravity came back in its conversation, the deck reads Antigravity's own debug log: a file only you can read in the deck's state folder, or the file your command already names with `--log-file`, which the deck empties first, as Antigravity does when it starts. If the log cannot be used or does not confirm the conversation, Start over is offered.
- **A prompt in the agent's command is sent again.** If the agent was started with a prompt on its command line, such as `claude "fix the login tests"`, it can receive that prompt again as a new message when it is restored. Agents the deck starts take their task as a message instead, so this applies only to a command you wrote that way.
- **The old agent must be gone.** The deck restores an agent only when it can confirm the agent it stopped is no longer running, so that two copies do not write to one conversation. An agent an older version of the deck started cannot be checked that way, so it is offered Start over instead.
- **The deck checks again when you choose.** Restore and Start over each check the item again at the moment they act: the worktree must still be there, and no newer agent may be working in the same folder. Start over is also refused while the item's branch has an open pull request, since the new agent would repeat its task beside it; Restore only mentions the pull request.
- **Start over starts a new conversation.** Start over is refused, and the new agent is stopped before it is sent anything, when the deck finds it would not start in a new conversation: for example when its command, or a script of yours that starts the agent by its name, continues or resumes an earlier conversation (such as `--continue`, `--resume` or `codex resume`), or when the agent is started by its full path. Remove that option from the command, or restore the agent instead. The deck checks only the agent it starts first, not a program your command starts after it, and it does not check Antigravity or a plain shell.
- **One at a time.** Restore and Start over act one at a time for each state folder, including another deck that shares it: while one is starting its agent, another is refused with `Refused: another restore or start over is in progress. …`. Restoring the same agent twice, or two agents that were in one conversation, brings back one of them; the other is refused while the restored agent runs.
- **If the restart note cannot be sent, nothing is restored.** If the restored agent's message cannot be delivered, the deck stops the agent again, and the item stays listed so you can try again.

### When an agent is not restored

The deck checks again when you confirm. When a check fails it starts nothing, and when the agent it started did not come back in its conversation it stops that agent before sending it anything. The answer says why, in words such as these:

| What it says | What it means | What to do |
|---|---|---|
| The agent cannot be restored with its conversation yet | The agent is one [Which agents can be restored](#which-agents-can-be-restored) marks "Not yet", or a plain shell. | Use **Start over in this worktree**. |
| The deck does not know which conversation the agent was in | The agent stopped before it reported its conversation, or it is an OpenCode agent that an earlier version of the deck started. | Use Start over. |
| The deck has no record of how the agent was started | The agent was started by an earlier version of the deck, which did not record its command. | Dismiss the item, and start the agent yourself in the folder it was working in. |
| An older version of the deck started this agent | That version did not record what the deck needs to check that the old agent has stopped. | Use Start over, or dismiss the item. |
| The deck already brought this agent back | An earlier restore or Start over brought this agent back, and another agent of the same item is still stopped. | Restore or start over the other agent, or dismiss the item. |
| The deck cannot confirm the old agent has stopped | The agent was started by an earlier version of the deck, or your system did not let the deck look at the old agent's processes. | Use Start over, or dismiss the item. |
| The old agent is still running | A process of the stopped agent is still running, and a second copy would write to the same conversation. | Stop that process, then restore again. |
| The agent's folder was moved, is gone, or others can write to it | The deck starts an agent only in the folder it was working in, and only when no other user can change that folder. An agent started through a symlink is not started where that symlink points now if it points at another folder; a restore of it says `Refused: the agent's folder was moved away, or its path now leads to a different folder.` On filesystems that record when a folder was created, such as ext4, Btrfs and APFS, a folder that was deleted and created again at the same path counts as a different folder too. On filesystems such as ext4, XFS, Btrfs and APFS, restarting the computer does not by itself make a folder count as moved. This check covers agents started by this version of the deck: an agent stopped under an earlier version is restored in whatever folder its path leads to now. | Move the original folder back to its path, point the symlink back at it, or remove the write access others have, then restore again. A folder that was deleted and created again is refused on those filesystems: dismiss the item and start the agent yourself in the new folder. Otherwise dismiss the item. For an agent stopped under an earlier version of the deck, check where its folder's path leads before you restore it. |
| The deck does not know which folder the agent ran in | The record of how the agent was started names no folder. | Dismiss the item, and start the agent yourself in the right folder. |
| The restart did not stop this agent | The item is listed for a report nobody received, but its agent finished on its own or is still running. | Read the report, then dismiss the item. |
| The deck tried to restore the agent's conversation and could not | An earlier restore of this agent did not bring its conversation back, so only Start over is offered now. | Use Start over, or dismiss the item. |
| This agent is already being restored or started over | Another restore or start-over of the same agent, from this or another client, has not finished yet. | Wait for it, then list the interrupted work again. |
| Another agent is in this conversation now | An agent the deck runs is in the same conversation, or is being restored into it, or an agent the deck could not confirm it stopped may still be. | Stop that agent first, or use Start over. If it keeps happening once you stopped it, the [deck log](troubleshooting.md#enabling-debug-logs) names the pane and process the deck is still waiting on. |
| Too many restores are waiting | Many restores are running at once, or are waiting for their agents to start. | Try again in a minute. |
| The deck could not start the agent | The agent's command could not be started, or the deck could not write to its state folder the note it keeps before starting an agent. | Try again. If it keeps happening, check that the deck's state folder has free space and can be written to, and read the [deck log](troubleshooting.md#enabling-debug-logs). |
| Another restore or start over is in progress | Another restore or start over, from this or another client, or from another deck sharing the state folder, is starting its agent now. | Wait for that restore to finish, then try again. |
| The unit's saved task is not there | Start over gives a dispatched unit its saved task again, and the file in the worktree's `.dot-agent-deck` folder is gone. | Start the agent yourself and give it the task, or dismiss the item. |
| The deck could not confirm that the agent started a new conversation | Start over started the agent, but the deck could not check how it was started: its command calls it by full path, a script replaced `PATH`, Claude Code came back in another conversation than the new one or reported none in time, or another agent came back in its earlier conversation. The deck stopped it before sending it anything. | Start the agent yourself, or dismiss the item. |
| The agent's command reopens an earlier conversation | The agent's command, or a script it runs, starts it with an option that continues, resumes or opens a conversation, such as `claude --continue` or `codex resume --last`. | Start the agent yourself without that option, or dismiss the item. |
| The deck could not confirm that all of it stopped | The deck stopped an agent it had just started, and part of it may still be running. | Find and stop that agent's processes, then try again. Until they are gone, the deck refuses to restore or start over this agent, and to restore any agent into a conversation that agent may be in. |
| Newer work is running in this agent's folder | Another agent the deck runs now was started in the same folder, such as a saved pane the TUI started fresh when it started. An agent that worked beside this one before the restart, and was brought back, does not count. | Stop that agent first, so two agents do not work in one folder, then try again. |
| Its branch has an open pull request | Start over would start the agent's task again beside the pull request it already opened. | Restore the agent with its conversation instead, or close the pull request first. |
| The deck's inbox cannot take the restart note now | The deck's message queue is full or its size limit is smaller than the restart note. | Try again in a minute. |
| The agent came back, but the deck could not give it its restart note | The agent did not get the message telling it the deck restarted, so the deck stopped it again. | Try again. The item is still listed. |
| The agent started over, but the deck could not give it its saved task | The message carrying the unit's task could not be delivered, so the deck stopped it rather than leave it with nothing to do. | Try again. The item is still listed. |
| The agent started, but the deck could not record it | The deck could not write down which agent took the stopped one's place, so it stopped the new agent again. | Try again. If it keeps happening, check that the deck's state folder has free space. |
| The request named an agent twice, named too many agents, or used an id that is too long | The `--agent` options repeat an agent, or name more agents than an item has. | Name each agent once. |
| The deck daemon was restarted or replaced while you were answering | From a shell, the deck that answered the question is not the one running now, so nothing was started. | Run the command again. |
| The agent came back without its conversation | The agent started, but not in its earlier conversation: its command calls it by full path, a script replaced `PATH` or dropped the arguments, the agent could not find the conversation, or it exited. The deck stopped it before sending it anything. | Check the ways of starting an agent that cannot be restored, in [Which agents can be restored](#which-agents-can-be-restored), and use Start over. If none applies and the [deck log](troubleshooting.md#enabling-debug-logs) was on, it says why; include it when you report the problem. |
| The worktree is no longer there | Start over runs in the item's worktree, which is gone. | Dismiss the item. |
| The saved task cannot be read safely | A dispatched unit's saved task file was replaced by a link, or others can read or change it. | Check the file in the worktree's `.dot-agent-deck` folder, or start the agent yourself. |
| An older version of the deck started this team member without recording its role, so it cannot come back in its team. | The orchestration or unit was started by a deck version that did not bring teams back after a restart. | Reclaim or dismiss it, and start the orchestration again. |
| Orchestrations come back in a later version | The daemon is from a deck version that does not bring teams back, and the item is an orchestration or a unit run by more than one agent. | Reclaim or dismiss it. |
| The deck could not read its whole work journal or all its records of how agents were started | Part of the record restoring is checked against could not be read, or was written by a newer version of the deck. | Try again later. After going back to an older version of the deck, upgrade again to restore. |

Reclaiming a worktree, dismissing an item and the list's other keys are on [Interrupted Work](interrupted-work.md).
