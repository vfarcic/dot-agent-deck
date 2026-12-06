# Interrupted Work

When the deck daemon restarts, the agents it was running stop. As soon as it is running again, the deck brings back on its own the agents it can: an agent it can restore with its conversation ([Which agents can be restored](#which-agents-can-be-restored)), such as Claude Code, comes back in it and waits for you, and an agent the deck cannot yet bring back with its conversation starts over in its folder ([What comes back on its own](#what-comes-back-on-its-own)). Orchestrations and dispatched units come back as teams ([Teams after a restart](#teams-after-a-restart)). Everything else stays behind with its branch, worktree and reports. **Interrupted work** is the list of what a restart left behind, so you can pick up where it stopped, clean up the worktrees you no longer need, and read the reports nobody received. You can also bring a listed agent back with its conversation yourself ([Restore an agent](#restore-an-agent)). The TUI, the desktop app and the `dot-agent-deck interrupted` command show the same list with the same words.

## What comes back on its own

Every restart counts: the daemon crashed, you stopped it with `dot-agent-deck daemon stop` or the TUI's **Stop**, you ran `daemon restart`, an upgrade restarted it, or you pressed **Replace daemon** in the desktop app. When the daemon starts again, it brings back each agent that ran: an agent you started yourself, a dispatched unit's agents and an orchestration's roles, one after another, oldest first. It does this whether or not the TUI or the desktop app is open.

- **Back with its conversation, waiting for you.** An agent that can be restored with its conversation ([Which agents can be restored](#which-agents-can-be-restored)) comes back the way **Restore only** brings it back: in its conversation, told that the deck restarted, and asked to do nothing until you tell it to continue ([What the restored agent is told](#what-the-restored-agent-is-told)). Read its pane, and tell it to continue when you are ready.
- **Started over without its conversation.** An agent of a kind the deck cannot yet restore with its conversation (the "Not yet" rows of that table) is started again in its folder with the command it was started with, as a new agent. The deck sends it nothing: no restart message, and a dispatched unit is not sent its saved task either. Read the branch, then send it its task with [Send saved task](#send-saved-task), or tell it what to do yourself. An agent of such a kind is started over only when its command is the agent's program by itself. With anything else it is not brought back ([below](#when-nothing-comes-back-on-its-own)).
- **Not brought back.** Everything else stays listed in Interrupted work, for you to restore by hand, reclaim or dismiss: a pane started without an agent such as a plain shell, even when you ran an agent in it, an agent that had not yet reported its conversation, an agent an older version of the deck started, including an orchestration's role, an agent whose earlier restore did not bring its conversation back, an agent whose command gives it a task, an agent warned that it was started outside the deck's launcher ([Warned while it runs](#warned-while-it-runs)), and an agent a check refused, for example because its folder was moved or newer work runs in it ([When an agent is not restored](#when-an-agent-is-not-restored)).

So an agent the deck brings back waits for you, whether it came back with its conversation or started over: one whose command gives it a task is left in the list instead ([below](#when-nothing-comes-back-on-its-own)). The deck normally starts agents with a command that gives them none and sends the task as a message. The deck goes by the command and by the options the agent's program on `PATH` is started with, so it does not see a task that a script of yours with the agent's name adds, that your own command or script sends by other means such as a pipe, or that reaches an agent it starts by its full path.

A restored or started-over agent appears as a new agent under the same name, a card in the TUI and a row on the desktop app's dashboard. Its item leaves the list once every agent of it is back, unless the item holds a report nobody read, which stays listed with it ([Reports nobody received](#reports-nobody-received)). Two agents that were working side by side in one folder both come back.

**Closing an agent is how you keep it from coming back.** An agent you closed is finished, not interrupted, so a restart never brings it back. Stopping the deck on purpose, with `daemon stop` or the TUI's **Stop**, still brings its agents back on the next start; close the ones you are done with first.

### Teams after a restart

An orchestration comes back as a team: each role that comes back is in its seat in its orchestration, shown as the orchestration's tab in the TUI and in the orchestration's group on the desktop app's dashboard, and a dispatched unit's agents come back the same way. Each member waits for you like any agent the deck brings back, and the deck sends none of them a task or a report again.

- **Reports still reach the right agent.** A worker still reports to its orchestrator, and a unit to the agent that dispatched it, once that agent is back too, even when you restore the members one at a time. A task a worker was given before the restart keeps its id, so when you tell the worker to continue, its report for that task reaches the restored orchestrator, and the orchestrator can delegate new tasks as before. A unit keeps its id and its name, so `dot-agent-deck close` still finds it, and no agent but the one that dispatched it can close it, including once the unit has reported before that agent came back. A report sent while the agent it goes to is not back yet is kept and listed with its work in Interrupted work. A unit an older version of the deck dispatched, which did not record which agent dispatched it, comes back with no dispatcher: no agent receives its report or can close it, its report is kept and listed with its work, and you close or dismiss it yourself.
- **Each member is told who it is now.** The message a restored role or unit gets says the pane it runs in now, its role and orchestration, who it reports to (its orchestrator's role, or the name of the agent that dispatched the unit), and which task or unit is still open because its `work-done` report has not arrived, to be sent once the agent is told to continue, or that none is. For a unit an older version of the deck dispatched, it says that the unit's dispatcher cannot be identified and that its report is kept for you. A restored orchestrator is told which tasks it is still waiting for, and from which role. After **Restore only** (always, for an automatic restore), the message also asks the agent to wait for you before it does anything.
- **Only tasks and units carry over.** A reply that names any other message sent before the restart is refused, as it was before.
- **A worker that starts fresh for each task** (`clear = true` on its role) comes back like any other agent when it was working on a task, with its conversation if its agent can be restored with one, so it can finish it, and is started over without its conversation when it was between tasks, as it would have been for its next task, whichever agent it runs.
- **Reports nobody read are counted, not delivered.** A report sent to an orchestrator or a dispatcher that the restart stopped before it read the report is not delivered to the restored agent. The message the restored agent gets says how many reports were kept, and each one stays listed with the work that sent it in Interrupted work ([Reports nobody received](#reports-nobody-received)), where `dot-agent-deck interrupted show` shows it.
- **A team an older version of the deck started** does not come back as a team: that version did not record each member's role, so its members are listed with `An older version of the deck started this team member without recording its role, so it cannot come back in its team.` Reclaim or dismiss it, and start the orchestration again.

Teams follow the same rules as single agents for which agents come back with their conversation ([Which agents can be restored](#which-agents-can-be-restored)): a member whose agent cannot be restored with its conversation, such as Devin, starts over in its seat, and its orchestrator or dispatcher is told nothing about it.

### What you see after the restart

The TUI and the desktop app show one notice saying what the restart did, with the same words. In the TUI it is the row above the footer, in the desktop app the notice in the corner:

> The deck restarted. Back with their conversations, waiting for you: coder, api-fix. Started over without their conversations: reviewer. reviewer: The agent cannot be restored with its conversation yet. Not brought back: docs-writer — see Interrupted work. docs-writer: The deck tried to restore the agent's conversation and could not.

Each agent is named by its card's label, and only the parts that apply are shown. After the agents that were started over or not brought back, the notice says why, one sentence per reason, naming the agents it applies to. An item's details in Interrupted work say the same under the agent, after `After the restart the deck did not bring this agent back on its own.` or `After the restart the deck started this agent over without its conversation.` While the deck is still bringing agents back, the notice says `Bringing agents back after the restart…` and fills in as each agent comes back. When a started-over unit's saved task was not sent, the TUI's notice adds `Its saved task was not sent. Select its card and press T to send it.` In the TUI, `a` shows the whole notice and `c` dismisses it; in the desktop app, close it with its `×`. The notice stays until you dismiss it, even when the deck disconnects or its Interrupted work list can no longer be read. If the daemon restarts again before you dismissed it, the new restart's outcomes are shown beside the earlier ones: in the TUI in the same notice, dismissed together with `c`; in the desktop app as a notice of their own, each closed with its own `×`. If that later restart brought nothing back on its own, for example because you turned bringing agents back off, the agents it stopped are named beside the earlier outcomes rather than hidden by them. The same goes for agents stopped by a restart the TUI or the desktop app did not see, for example while it was disconnected, when a later restart's outcomes do not account for them. In the TUI the footer names them first, and `c` dismisses the earlier outcomes and leaves them in the notice, so a second `c` dismisses them; in the desktop app they have a notice of their own, which closing the earlier outcomes' notice leaves in place. When the restart left work behind, the notice also says how many interrupted items there are, as it does after any restart ([Open the list](#open-the-list)).

From a shell, `dot-agent-deck interrupted list` prints the notice's words for the running daemon's last restart above the list, also when nothing is left listed, and `dot-agent-deck interrupted show <id>` prints the same line under each agent the deck started over or did not bring back. If that status cannot be read, for example because the daemon did not answer in time or was restarted after `show` read the item, `show` prints the item with `After-restart status could not be read.` under it instead; with a daemon from an older version that does not report the status, it prints the item with no status line. They show only that restart, not the earlier ones the TUI or the desktop app may still show beside it, and dismissing the notice in the TUI or the desktop app does not remove it from the CLI's output, which shows it for as long as that daemon runs. Where the TUI says to press `T` for a saved task that was not sent, both say `Its saved task was not sent.` and name the command that sends it, `dot-agent-deck send-saved-task <agent-id>`, with the new agent's id: `interrupted list` under the notice, after the agent's name, and `interrupted show` under the agent.

While the deck is bringing an agent back, starting the same command in the same folder yourself is refused with `The deck is bringing this agent back after its restart.`, so you do not end up with two copies. When the TUI starts again after a restart, it starts the panes of your last session, except the agents the deck brought back or left listed in Interrupted work; a plain shell pane still starts. Starting an agent the deck already brought back from a saved session is refused with `This agent is already back after the deck restarted.` while that agent runs, and starting one that is or may be listed is refused with `The deck did not start this agent from the saved workspace, because it is or may be listed in Interrupted work. Open Interrupted work to restore it or start it over.` If the TUI cannot read the list when it starts, it leaves out the dashboard's agent panes and names each one; plain shells start as before. When the TUI detects that the deck restarted during its start and then cannot list the new deck's agents, it holds the saved workspace back. The status line says `Saved workspace not restored: the daemon's agents could not be listed`, and the full warning is printed when the TUI exits. Start any pane that is missing from the dashboard yourself. A plain shell here is a pane with no command, or whose command is only the name of a shell, such as `bash` or `/bin/zsh`; with anything after the name, the deck treats it as an agent pane.

A saved orchestration tab is not opened again when the deck brought that team back or lists it in Interrupted work, as an orchestration or as a dispatched unit: the restored team's tab is shown instead, or you restore it from the list. A team the deck brought back is matched to its saved tab by its folder, its orchestration's name and the tab's title, so two tabs of one orchestration in one folder that you titled apart are told apart, and so are two orchestrations in one folder under the same title; a team listed in Interrupted work is matched by its orchestration's name and its folder, whatever the tab's title. When the TUI cannot ask the daemon, cannot read its list in time, or gets a list too incomplete to tell whether the team is in it, it does not open the saved tab either: nothing of the team is started and its prompt is not sent. It names the team on its status line, which shows it only briefly after the TUI starts, and prints the full warning when you quit; look for the team in Interrupted work. The tab stays in your saved session, also when you reattach to a deck that is still running or the TUI starts only your missing shells, until the team is started again, the daemon has it, or you open the same team under the same title yourself and later close that tab, also when you close what is left of the tab after its orchestrator stopped or after a close that could not stop every agent. With two such teams saved alike, in one folder with one configuration and title, each team the deck has stands for one of them, whether its tab is open, it is listed in Interrupted work, or both, because the deck brought it back only partly: the other stays in your saved session, and closing the tab removes only one. When the deck has the team only once, or the TUI cannot tell whether a listed team is the one whose tab is open, for example with a daemon from an earlier version of the deck, the TUI names the other on its status line as a team it did not start again, as above. A saved team also stays, with a warning, when a problem that can go away stops it from starting: its project folder or configuration file is missing, its configuration file cannot be read, its commands' approval cannot be checked or recorded (or the deck is a version that cannot ask you to approve them), or its tab fails to start in a way the deck is sure started none of its agents. Nothing of it is started then, and a later start tries it again. Declining the approval prompt keeps it for the next start too. It is removed from your saved session, with a warning that says why, when the team is no longer in the project's configuration, its roles changed, it now points at another folder, or its tab failed to start after part of the team had started, or may have started, such as when the deck started an agent but could not hand it its first prompt, lost track of an agent while starting it, or runs an older version that cannot say whether it started one: starting it again could repeat the work that part already began, so start it yourself if you still need it. So a held team is started on a later start once the daemon can say it does not have it; if the daemon has the team by then, its tab is shown instead. With two TUIs open on one deck at once, both may start it. The TUI opens the saved tab again and sends its orchestrator the saved prompt again only when the deck did neither: for a team whose members an older version of the deck started without recording their roles, or with a daemon from a deck version that does not bring teams back. Check the branch before you let it work. The desktop app saves no workspace, so it does not do this.

### Send saved task

A dispatched unit that the deck started over after a restart was not sent its saved task. When you have read what its branch already holds and want the unit to carry on with that task, send it:

- **TUI**: select the agent's card and press `T` (`send_saved_task` in `keybindings.toml`, see [Keyboard Shortcuts](keyboard-shortcuts.md#actions-and-defaults)). The status line says `Saved task sent.`
- **Desktop app**: press **Send saved task** on the agent's row on the dashboard, or press `T` on the dashboard when one agent has a saved task waiting; with several, `T` sends none and says `Several agents have a saved task waiting. Send one with the Send saved task button on its row.` Hovering the button says `Started over after the restart without its conversation. Its saved task was not sent.` Once the task is sent, the row says `Saved task sent.` and the button stays greyed out.
- **Voice**: say **"send saved task"**, or name the agent, such as "send fix-login its saved task" ([Voice Control](desktop/voice.md#interrupted-work)). Nothing is sent while a dialog is open over the dashboard.
- **From a shell**: `dot-agent-deck send-saved-task <agent-id>`, with the agent's id as `dot-agent-deck daemon status` prints it. It exits 0 when the task was sent, 1 when it was refused or failed, 2 when the running daemon cannot send saved tasks, and 3 when no deck daemon is running.

The task is sent once, and only to the agent the deck started over, on the deck whose card or row you used: an agent with no task waiting is refused with `Refused: this agent has no saved task waiting to be sent.`, and if the deck restarted since the agent was shown, nothing is sent and you see `Refused: the deck restarted since this agent was shown, so its saved task was not sent. Look at the agent again and send it from there.` Send saved task is offered until the agent exits or the daemon restarts again. If the agent exits by itself, or the daemon stops or restarts, before its task was sent, the unit is listed in Interrupted work again, without a separate item for the agent the deck started, and starting it over there gives it its saved task. If you close that agent yourself, the unit stays closed. If the deck says `The deck could not send the saved task. Give it to the agent yourself.` or `Refused: the deck could not record that it is sending the saved task, so it did not send it. Give it to the agent yourself.`, or the daemon stopped while it was sending the task and the unit is not listed again, the task is still in the worktree's `.dot-agent-deck` folder, in the `dispatch-task-*.md` file, for you to give to the agent. Like restoring, sending a saved task is for you to do: from an agent's pane it is refused.

### When nothing comes back on its own

- **The deck stopped unexpectedly soon after it brought agents back.** If the daemon stops unexpectedly while it is bringing agents back, or within five minutes after, an agent it brought back may be what stopped it. So on its next start it brings nothing back, and the notice says `The deck stopped unexpectedly soon after it last restored agents, so this time it did not bring them back. They are listed in Interrupted work.` Look at those agents before you restore them by hand; the deck does not try them again on its own. A stop you asked for does not count, and neither does a crash more than five minutes after the agents came back. If you stop the deck while it is still bringing agents back, the agents it had not begun to bring back come back at its next start. That includes the rest of a team it had partly brought back: they return to the team's tab beside the members already back, and a worker's report still reaches its orchestrator. An agent it was bringing back at the moment you stopped it may instead stay listed in Interrupted work for you to restore by hand.
- **The computer restarted.** After a reboot, the agents that ran before it are not brought back on its own, and neither is an agent when the deck cannot tell whether the computer restarted since it ran. Those agents are listed as `Not brought back` in the notice and stay in Interrupted work with `The computer restarted since this agent ran, so the deck did not bring it back.`; restore the ones you want by hand.
- **The agent's command gives it a task.** An agent whose command gives it a task or runs it without you, such as `claude "fix the login tests"`, `claude -p …`, `codex exec …` or `opencode run "…"`, is not brought back on its own, with its conversation or started over, since it would run that task again. For OpenCode, any argument counts as a task except the options `--model`, `--agent`, `--log-level`, `--print-logs` and `--standalone`; for Pi, any except `--provider`, `--model`, `--thinking` and `--approve`; for Antigravity, any except `--model`, `--effort`, `--mode`, `--add-dir`, `--log-file`, `--sandbox` and `--dangerously-skip-permissions`. For a kind of agent whose options the deck does not know, such as Devin, any option or argument in the command counts as a task, so only the bare program, such as `devin`, is started over on its own. It is listed as `Not brought back` with `The agent's command gives it a task or runs it without you, so the deck did not bring it back on its own: that would run the task again. Restore it yourself if you want it to.`
- **The deck cannot tell whether the agent's old process stopped.** An agent the deck would start over is left listed when it cannot account for the old agent's process, with `The deck cannot tell whether this agent's old process is gone, so it did not start the agent over on its own. Start it over yourself once you know it has stopped.`
- **The deck could not read its config file.** When `config.toml` exists but cannot be read, for example after an edit left a typo in it, the deck cannot tell whether you turned bringing agents back off, so it brings nothing back on its own and the notice says `The deck could not read its config file, so it does not bring agents back on its own until the file is fixed. They are listed in Interrupted work.` Fix the file, or decide with `DOT_AGENT_DECK_AUTO_RESTORE` ([below](#turn-off-bringing-agents-back)); the agents of that restart stay listed for you to restore by hand. With no `config.toml` at all, agents come back as usual.
- **The deck could not read its record of earlier restarts.** The deck keeps a small record of what each start brought back, which is how it notices a crash soon after bringing agents back. When part of that record cannot be read, it brings nothing back on its own and says `The deck could not read its record of earlier restarts, so it does not bring agents back on its own. They are listed in Interrupted work.`
- **You turned it off** ([below](#turn-off-bringing-agents-back)). The notice then names the stopped agents, `The deck restarted; these agents were stopped: …`, and they stay listed.
- **The first start of a deck version that brings agents back** brings back only the agents the latest restart stopped. Work interrupted earlier stays listed.
- **An agent the deck tried once is not tried again.** An agent that was not brought back after one restart stays listed; a later restart does not try it again. At most 64 agents come back after one restart, and the rest stay listed.
- **Native Windows**, which the deck does not run on, brings nothing back.

### Turn off bringing agents back

Agents come back on their own by default. To leave every interrupted agent in the list for you to restore by hand instead, set `restore_after_restart` to `false` in the `[daemon]` table of `config.toml`:

```bash
dot-agent-deck config set daemon.restore_after_restart false
```

The daemon reads it each time it starts, so the next restart follows it; for a remote daemon, set it on that host. `DOT_AGENT_DECK_AUTO_RESTORE=off` (or `0`, `false`, `no`) in the daemon's environment turns it off too, and `on` (or `1`, `true`, `yes`) turns it on; either wins over the file ([Configuration](configuration.md#configtoml-reference)). If `config.toml` cannot be read, nothing comes back on its own until you fix it or set the variable ([When nothing comes back on its own](#when-nothing-comes-back-on-its-own)).

### Before you stop, restart or upgrade

Before a restart stops agents, the deck says what will become of each one once the daemon starts again, with one of three phrases after its name: `back with its conversation, waiting for you`, `starts over without its conversation; its saved task is not sent`, or `will not come back`. After the last two it says why, such as `reviewer — will not come back. It was started outside the deck's launcher.`

The deck says an agent comes back when, by what it can read now, the next start would bring it back. A task that a script of yours adds to the agent's command before the deck checks it is seen when the agent is started, and the agent is then left listed; what the check does not see is under [What comes back on its own](#what-comes-back-on-its-own). When more than 64 agents are running, when the deck could not read its whole work journal, all its records of how agents were started, the reports it kept or its record of earlier restarts, or when it could not read `config.toml`, it says every agent `will not come back`, and why. During an upgrade, the version being installed is the one that brings agents back, so the deck asks that version what it would do and shows its answer.

- **TUI**: the quit dialog lists them under `When the deck starts again after Stop:`, and the prompt the TUI shows when it finds a daemon from another version lists them under `Restarting to upgrade restarts these agents:`.
- **Desktop app**: the **Upgrade** and **Replace daemon** dialogs show the phrase beside each agent they list.
- **From a shell**: `dot-agent-deck remote upgrade` shows the phrase beside each agent it lists.

Since agents that come back with their conversation lose nothing, stopping no longer waits for them. `dot-agent-deck daemon stop`, `daemon restart`, the TUI's **Stop** and the desktop app's **Stop daemon** refuse only while an agent runs that would start over or not come back, and name those agents. A worker of a `clear = true` role that is between tasks does not hold the stop up, although it starts over, whichever agent it runs: it would have started fresh for its next task anyway. Apart from such a worker, the same goes for an orchestration's roles as for any agent: a role that comes back with its conversation no longer holds the stop up, and one that would start over or not come back does. A daemon from a deck version that does not bring teams back still refuses while any orchestration role runs. When the TUI's **Stop** or the desktop app's **Stop daemon** is refused, the deck and its agents keep running, and both show the same `Stop refused` dialog: the refusal, each agent that holds it up with what would become of it, and how to stop anyway, `To stop anyway, run: dot-agent-deck daemon stop --force`. Neither app stops anyway by itself; run that command on the daemon's computer if you accept that those agents start over or stay listed. In the TUI, press Enter or Esc to return to the deck; in the desktop app, press **OK**. When the daemon does not answer whether a stop is safe, `daemon stop`, `daemon restart`, the TUI's **Stop** and the desktop app's **Stop daemon** for this computer's daemon stop nothing and say `The deck could not check whether a stop is safe, so it stopped nothing.`, followed by that same command. An upgrade is different: it always asks you before it restarts a daemon that runs agents, whatever it says will become of them. An upgrade with nobody to ask, such as `remote upgrade` without a terminal, keeps the old daemon running, as before.

## What is listed

Each item is one piece of work that a restart stopped before it finished:

- **Units** that `dot-agent-deck dispatch` started, single agents and orchestrations alike, with the unit's branch (`agent/dispatch-<name>`) and worktree. A unit whose agent had started but had not yet received its task when the daemon stopped is listed too, and its worktree and branch are kept for it.
- **Orchestrations** you started from the TUI or the desktop app, or that a schedule started, as one item for the whole team.
- **Other agents**: agents you started yourself, or that a plain schedule started, in a folder of yours rather than in a worktree the deck created. They are listed in a group of their own, under **Other agents**.

Each item shows what the deck knows about it: its name, branch and worktree (a plain agent's folder), the dispatcher or schedule that started it, its last recorded step and when, and how far it got. When the deck can read them, it also shows the worktree's Git facts on one line: whether the worktree is still on disk, whether it has uncommitted changes, how many commits are on no remote, whether the branch still exists, and the state of the branch's pull request (`pull request open`, `merged`, `closed`, `no pull request`, or `pull request unknown` when the GitHub CLI could not tell, for example because it is not installed or signed in, or did not answer in time).

Work that finished, work you closed and work that is still running are listed only when they carry a report nobody received (below).

The list is not a permanent inventory. The deck forgets old work after a while, so older items can leave the list on their own even when you neither reclaimed nor dismissed them, and their worktrees and branches stay on disk when they do. Reclaim what you no longer need while it is listed.

### Reports nobody received

A worker or a unit sends its report to the orchestrator or dispatcher that gave it the task. When that agent is no longer running, the deck keeps the report instead of handing it to whoever took its place, and lists it with the work that sent it. This happens after a restart, and also while the deck keeps running, for example when you closed the dispatcher before its unit reported: the unit is then listed with its report even though no restart happened.

Each kept report is shown with its id and `kept until <date>`, the day the deck deletes it. Open an item's details to read a report's text. Report text is written by an agent, so the deck shows it marked as untrusted, as it does everywhere else.

## Open the list

### TUI

When the daemon the TUI is attached to has interrupted work, a row above the footer says how many items there are, such as `3 interrupted items from before the restart`, with `[Show I]` and `[Hide X]`. The row counts what the daemon listed when the TUI attached, opened the list, or reclaimed or dismissed an item; `I` asks the daemon again, so it also finds a report kept since then. If the daemon could not read its whole work journal and listed nothing, the row says `The deck could not read its whole work journal, so some interrupted work may not be listed.` instead, with the same buttons. In command mode, press `I` (or click `[Show I]`) to open the **Interrupted work** list, and `X` to hide the row. If you are typing in a pane, press `Ctrl+D` first. Hiding the row is not saved: it comes back when the TUI attaches to a restarted daemon or is started again. `I` opens the list whether or not the row is shown.

After a restart, the list of stopped agents that the restart notice opens with `a` ([The deck restarted and its agents disappeared](troubleshooting.md#the-deck-restarted-and-its-agents-disappeared)) also says how many interrupted items there are, or that some may not be listed when the daemon could not read its whole work journal, and `I` opens their list from there.

The list shows its keys along its bottom. In the list:

| Key | Action |
|---|---|
| `j` / `k` or `Down` / `Up` | Select an item |
| `Enter` | Open the item's details; in the details, show the text of its kept reports |
| `n` / `p` | In the details, the next or previous page of reports, when an item has more than one page |
| `r` | **Reclaim** the selected unit or orchestration (asks first) |
| `d` | **Dismiss** the selected item |
| `D` | **Dismiss all** (asks first) |
| `y` / `n` | Answer a reclaim or dismiss-all question |
| `Esc`, `q` or `I` | `I` closes from the item list; `Esc` or `q` return from an item's details or a question, then close from the list |
| `X` | Hide the row above the footer; the list stays open and nothing is dismissed |

You can rebind `I` and `X` in `keybindings.toml` (`interrupted_work` and `hide_interrupted_work`, see [Keyboard Shortcuts](keyboard-shortcuts.md#actions-and-defaults)); the keys inside the list are fixed.

### Desktop app

On the agent dashboard, each daemon that has interrupted work shows a banner in its section with the same words, such as `3 interrupted items from before the restart`, and **Show** and **Hide** buttons. **Show** opens that daemon's **Interrupted work** dialog. **Hide** hides the banner until the app connects to a restarted daemon or is started again. A daemon whose list came back empty because it could not read its whole work journal shows a banner too, saying `The deck could not read its whole work journal, so some interrupted work may not be listed.`, with the same buttons. The banner counts what the daemon listed when the app connected to it, opened its dialog, or reclaimed or dismissed an item. After a restart, the notice in the corner that names the stopped agents also says how many interrupted items there are, or that some may not be listed, with a **Show** button that opens the dashboard and, when only one daemon has interrupted work, its dialog.

You can also press `I` on the dashboard. It asks the daemons for their interrupted work again before deciding, so it finds work left since the banner was last updated. With one daemon connected, it opens that daemon's dialog; with several, it opens the dialog of the one that has interrupted work, or, when several have or may have it, the dashboard says which ones and you open the one you want from its banner; a banner you hid comes back for this. If a daemon could not be asked, the dashboard says so rather than that there is nothing. `X` hides the banner, as its **Hide** button does; with several banners on the dashboard, `X` hides none and you use the **Hide** of the one you mean.

In the dialog, click an item to select it, or use the same keys as the TUI: `j` / `k`, `Enter`, `n` / `p`, `r`, `d`, `D`, `y` / `n`, and `Esc`, `q` or `I` as in the TUI: `I` closes from the item list, and `Esc` or `q` return from an item's details or a question, then close from the list. `X` hides the daemon's banner behind the dialog and leaves the dialog open, as the TUI's `X` hides its row. In an item's details, its reports and a question, `j` / `k` scroll the dialog. The buttons along the dialog's bottom are **Details**, **Show reports**, **Next reports**, **Previous reports**, **Reclaim**, **Dismiss**, **Dismiss all**, **Back** and **Restore** ([Restore an agent](#restore-an-agent)), whose keys `s`, `c`, `o` and `w` are the TUI's too.

By voice ([Voice Control](desktop/voice.md#interrupted-work)), say:

- **"show interrupted work"** (or "what did the restart leave behind?") to open the dialog. With several daemons, name the one you mean, for example "show interrupted work on build box".
- **"reclaim the first one"**, or name the item, such as "reclaim fix-login". The app checks what reclaiming would do and reads the answer back; the reclaim itself waits for you to confirm on screen.
- **"dismiss the second one"**: the dialog asks whether to dismiss that item, and you confirm on screen.
- **"dismiss all"**: the dialog asks whether to dismiss every item, and you confirm on screen.
- **"show the details of the first one"**, **"show its reports"**, **"next reports"** and **"previous reports"** to read an item on screen. The app does not read them aloud.

### From a shell

```bash
dot-agent-deck interrupted list                 # every item, newest first, with its id
dot-agent-deck interrupted show <id>            # one item, with the text of its kept reports
dot-agent-deck interrupted reclaim <id>         # remove its worktree, keep its branch
dot-agent-deck interrupted dismiss <id>...      # stop listing these items
dot-agent-deck interrupted dismiss --all        # stop listing every item (asks first)
```

`<id>` is the id `list` prints, or the item's name or branch when only one item has it, or the end of its id.

| Option | Command | What it does |
|---|---|---|
| `--json` | `list` | Print the list as JSON, for a script |
| `--no-git` | `list` | Leave out the Git and pull request facts, so no `git` or `gh` runs and the list answers sooner |
| `--report <REPORT_ID>` | `show` | Show the text of one of the item's kept reports |
| `--reports-from <N>` | `show` | Show the item's kept reports from the Nth on (counting from 0), a page at a time; each page says where the next one starts |
| `--dry-run` | `reclaim` | Say what reclaiming would do, and change nothing |
| `--yes` | `dismiss --all` | Dismiss every item without asking. Without a terminal to ask on, `--all` needs it |

| Exit status | Meaning |
|---|---|
| 0 | Done |
| 1 | Refused, kept the worktree, named no listed item, or failed |
| 2 | The running daemon does not support interrupted work, or, for `restore` and `start-over`, restoring |
| 3 | No deck daemon is running |

## Reclaim a worktree

**Reclaim** removes the item's worktree and keeps its branch, so the work you committed is still there and a pull request from it is untouched. It is offered for units and orchestrations, and it removes a worktree only when the deck created it for that work, as it does for a dispatched unit. A team you started in your own folder ran there, not in a worktree the deck created: reclaim refuses it and removes nothing, and you can dismiss it. The same goes for a unit dispatched with `--dir` into a folder that already existed ([Dispatcher Mode → Continue work in an existing directory](dispatcher-mode.md#continue-work-in-an-existing-directory)): that folder was not created for this work, so reclaim leaves it alone. A plain agent's folder is yours too, so there is nothing to reclaim: dismiss it instead.

> **Copy what you want to keep first.** Reclaim deletes the whole worktree folder, including the files Git ignores there, such as build output, local notes or a saved task. The branch keeps only what was committed.

The TUI and the desktop app first check what reclaiming would do and show it, such as `Reclaim would remove its worktree and keep its branch.`, and remove the worktree only when you answer `y` or click **Reclaim** to confirm. From a shell, `reclaim --dry-run` shows the same answer and `reclaim` acts on it. The item then leaves the list: `Reclaimed: its worktree was removed and its branch kept.`

Commits on the branch that are on no remote do not stop a reclaim, since the branch keeps them. The deck counts them and tells you, for example `2 commits on its branch are on no remote; the branch keeps them.`, so you know to push them.

The deck keeps the worktree, removes nothing and says why when:

- it has uncommitted changes: commit or discard them, then reclaim it again;
- other worktrees or Git checkouts lie inside it, of its own repository or of any other, which it names: move or remove those first;
- the deck could not check whether it has uncommitted changes or whether anything like that lies inside it;
- the deck could not get its repository's worktree lock in time, or could not take it at all: reclaim it again;
- it was moved, replaced, created again by a later run or switched to another branch while it was being reclaimed: list the interrupted work again;
- Git could not remove it, or the removal did not finish in time. In that last case it may still be removed, and the deck records it if it is.

It refuses, also without removing anything, when the worktree is no longer on disk, is not a Git worktree, has a different branch checked out than the one the work started on, was not created by the deck, or still has an agent running in it, or when the deck cannot tell whether one is. It also refuses an older item whose work was dispatched again at the same folder, since that worktree now holds the later run's work: `Refused: a later run used this worktree, …`. Dismiss the older item; the later run's item is the one to reclaim if a restart interrupted it too.

It also refuses when it cannot confirm the worktree is still the item's: `Refused: the deck cannot confirm this worktree is still this item's, …`. You see this for a worktree an older version of the deck created, since those do not record which run they were created for, and for one whose record the deck cannot read. Dismiss the item. If you no longer need the worktree, copy out anything you want to keep, including files Git ignores, then run `git worktree remove <worktree>` from the repository, or let `dot-agent-deck worktree reclaim` remove it once its pull request has merged ([Dispatcher Mode → Finish up](dispatcher-mode.md#finish-up)).

The branch is never deleted. A kept branch stops you dispatching a unit of the same name again; delete it with `git branch -D agent/dispatch-<name>` when you no longer need it.

## Dismiss

**Dismiss** takes an item off the list and changes nothing else: its worktree, branch and kept reports stay as they are, and the reports are still deleted on their `kept until` date. In the TUI and the desktop app, `d` and the **Dismiss** button dismiss the selected item at once; asking by voice shows a question first. In both clients **Dismiss all** asks first and dismisses exactly the items its question named, so an item that appears while you are answering is not swept up. From a shell, `dismiss --all` asks on the terminal and then dismisses exactly the items it listed, or dismisses without asking with `--yes`. A dismissal is saved: a dismissed item stays off the list after later restarts, in every client.

A **Dismiss all** of many items, or a `dismiss` naming many, is sent in parts, all to the same daemon. If that daemon is restarted, stops answering or refuses partway through, the rest are not sent, and the answer says how many items were not, or may not have been, dismissed, such as `1 more item may not have been dismissed: the deck daemon was replaced. List the interrupted work again.`; from a shell the command then exits 1. Open the list again to see what is left.

## Restore an agent

The deck brings most single agents back by itself after a restart ([What comes back on its own](#what-comes-back-on-its-own)). **Restore** is for the agents it left listed. It brings a stopped agent back with its conversation: the deck starts the agent again with the command it was started with, in the folder it was working in, and the agent continues the same conversation instead of starting a blank one. It is offered for an item with an agent to restore: an agent you started yourself, a unit, or an orchestration. An item with several agents, such as an orchestration, lists them in its details with what they were (name, role, folder), and Restore brings back one of them at a time, the first one that can still be restored; choose Restore again for the next. Each comes back in its seat, as after a restart ([Teams after a restart](#teams-after-a-restart)). An item that lists no agent offers no Restore: the TUI shows no `s` for it and the desktop app no **Restore** button, and asking by voice answers `This item lists no agent to restore.`

The TUI and the desktop app ask before restoring, and from a shell you choose with an option. You choose between:

- **Restore and continue**: the agent comes back and picks up where it stopped. If its last turn was cut off, it first checks what already happened, then carries on without doing it again.
- **Restore only**: the agent comes back and waits until you tell it to continue.
- **Start over in this worktree**: offered instead when the agent cannot be restored with its conversation (below). The deck starts the agent's command again in the same folder as a new agent with no memory of the earlier conversation. A dispatched unit is given its saved task again as its first message; an agent you started yourself is started with no task. The work already committed in the worktree is still there, so read the branch before you let it repeat anything.

The restored agent appears as a new agent on the dashboard, a card in the TUI and a row on the desktop app's dashboard, under the same name, and the item leaves the list. A started-over agent appears the same way. An agent you started yourself whose pane ran more than one agent before the restart lists each of them; while one of them is not back, the item stays listed, the agents already back say `The deck already brought this agent back.` and are not offered again, and the others are offered what they were offered before.

### What the restored agent is told

As soon as the agent is back in its conversation, the deck sends it one message saying that the deck restarted and resumed its session:

- After **Restore and continue**, the message tells the agent that its previous turn may have been cut off. It asks the agent to check the current state first (`git status`, `git log`, and whether anything was already pushed, opened or sent), then continue from where it stopped without repeating what already happened, and to do nothing and wait for the next message if its previous turn had finished.
- After **Restore only**, the message tells the agent the same, but asks it to do nothing until you tell it to continue, and to check the current state when you do.

A restored member of an orchestration or a dispatched unit is also told its new pane, its role, who it reports to and what it still owes ([Teams after a restart](#teams-after-a-restart)).

A started-over agent gets no such message: it has no earlier conversation to be told about.

### TUI and desktop app

The TUI and the desktop app use the same words and the same keys. Open the **Interrupted work** list (`I`), select the item, and:

| Key | Action |
|---|---|
| `s` | **Restore** the selected item, in the list or in its details: opens the question |
| `c` | In the question, **Restore and continue** |
| `o` | In the question, **Restore only** |
| `w` | In the question, **Start over in this worktree**, when it is offered |
| `Esc`, `q` or `n` | Leave the question without restoring anything |

The question names the agent, and for an agent that can only start over it says why. An item's details list each of its agents with whether it can be restored, and the question also says `Its branch has an open pull request, which the agent may change.` when the list found an open pull request on the item's branch. While a restore is starting the agent, the question stays on screen and takes no other choice. When the restore works, the list closes and the restored agent is on the dashboard; when it does not, the list says why. If the daemon is from a version that cannot restore agents, the TUI or the desktop app says so and restores nothing.

In the desktop app the dialog also has a **Restore** button, in the list and in an item's details, and the question shows **Restore and continue**, **Restore only**, **Start over in this worktree** (when it is offered) and **Back** as buttons. With several daemons, the agent comes back on the daemon whose dialog you used.

By voice ([Voice Control](desktop/voice.md#interrupted-work)), say **"restore the agent"**, **"bring back fix-login"** or **"resume fix-login's conversation"** to open the question for that item. Choosing **Restore and continue**, **Restore only** or **Start over in this worktree** is done on screen, since each starts an agent that spends credits and may push or send.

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
| `--agent <attempt>` | `restore`, `start-over` | The agent to act on. `restore` acts on every agent of the item that can be restored when you leave it out; `start-over` needs it |
| `--dry-run` | `restore`, `start-over` | Say what would happen, and start nothing. When the item's branch has an open pull request, it also says `Its branch has an open pull request, which the agent may change.` |
| `--yes` | `restore`, `start-over` | Act without asking. Without a terminal to ask on, it is needed. On a terminal, the question names an open pull request on the item's branch, as `--dry-run` does |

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

For some of those launches you do not have to wait for a restart to find out. When an agent starts and the deck can tell it was not started the way a restore needs, its card in the TUI says so while it runs, and so do its row on the desktop app's dashboard and the header of its pane when you open it:

> Won't come back after a restart: it was started outside the deck's launcher.

The words are the same in both clients. The deck can tell, and warns, when your command or a script it runs:

- calls the agent by its full path, such as `/usr/local/bin/claude`;
- replaces `PATH` before it starts the agent, so the deck's folder is no longer on it (adding a folder to the end of `PATH` keeps it, and is not warned);
- puts a folder holding the agent in front of the others on `PATH`, such as `export PATH=/opt/claude/bin:$PATH` before running `claude`.

The agent is also warned when you start it by name but the deck program that put its folder on `PATH` is no longer there, for example a development build you deleted while its daemon still runs: the agent still starts, outside the launcher.

The deck cannot tell, and does not warn, when:

- a wrapper drops the arguments it is given;
- a wrapper starts the agent with a different home or configuration folder;
- the agent is set up to send the deck no reports, since the deck learns how the agent started from its reports.

So an agent without the warning does not promise that the agent will come back. The table in [When an agent is not restored](#when-an-agent-is-not-restored) still says what happened when one does not.

[Before a restart](#before-you-stop-restart-or-upgrade), the deck says a warned agent `will not come back`, followed by `It was started outside the deck's launcher.`, the reason its card gives. A stop is refused while it runs, as it is for any agent that would not come back with its conversation. After the restart the deck does not bring it back on its own: it stays listed in Interrupted work, and the restart notice names it under `Not brought back` with that reason.

Each agent you start in a pane is checked on its own: if you exit an agent in a shell pane and start another one there, the new one gets its own warning, or none. The warning goes when the agent exits, or, if the deck does not hear that it exited, when the next agent started in that pane first reports to the deck. While an agent the deck cannot restore with its conversation, such as Devin, is the one reporting in the pane, the card in the TUI and the row in the desktop app show no warning; if the warned agent reports again, for example because it started Devin itself and is still running, the warning is shown again. Pi does not tell the deck when it exits, so a Pi you start again in the same pane counts as a new one once it reports a different conversation; a Pi that continues the same conversation keeps the warning of the one before it, or its absence. Clearing the conversation with Claude Code's `/clear` keeps it, as the agent is still the one that was started outside the launcher, and its card in the TUI and its row in the desktop app go on showing the agent and the warning while the next conversation starts.

The warning is shown only for an agent the deck could restore with its conversation: not for Devin or a plain shell, and not on Windows. An agent the deck brought back or started over is not warned, and neither is one that was already running before the deck's daemon restarted, or one started by a deck version without this check. To clear the warning, exit the agent and start it again by its name, without changing `PATH` first.

### Things to know

- **A restored unit reports only to the agent that dispatched it.** When that agent did not come back, for example because you closed it, the unit's report is kept and listed with the unit in Interrupted work rather than given to another agent. Read it there, and tell whoever needs to know.
- **Claude Code may ask for permissions it did not ask for before.** An agent started to skip permission prompts can ask for them again after it is restored. Answer them in its pane.
- **Antigravity is restored with a debug log.** To confirm that Antigravity came back in its conversation, the deck reads Antigravity's own debug log: a file only you can read in the deck's state folder, or the file your command already names with `--log-file`, which the deck empties first, as Antigravity does when it starts. If the log cannot be used or does not confirm the conversation, Start over is offered.
- **A prompt in the agent's command is sent again.** If the agent was started with a prompt on its command line, such as `claude "fix the login tests"`, the agent can receive that prompt again as a new message when it is restored. Agents the deck starts normally take their task as a message instead, so this applies only to a command you wrote that way.
- **Starting the TUI again does not start a listed agent blank.** When the TUI starts with a daemon that runs no agents, or only the agents it brought back on its own, it starts the panes of your last session again. A saved pane that the deck is bringing back on its own is not started again, and neither is one whose agent is listed in Interrupted work with the same folder and command, whether it can be restored or only started over: do that from **Interrupted work** instead, so you do not get a blank copy beside it. When the TUI cannot read the list, or the daemon cannot read all of its records, the dashboard's agent panes are left out too, and plain shells start as before. A saved orchestration tab is opened again only when the deck neither brought its team back nor lists it ([What you see after the restart](#what-you-see-after-the-restart)). With a daemon from a deck version that does not bring agents back on its own, a pane whose agent can only start over starts as before, and when the list cannot be read every saved pane does.
- **The old agent must be gone.** The deck restores an agent only when it can confirm the agent it stopped is no longer running, so that two copies of it do not write to one conversation. An agent an older version of the deck started cannot be checked that way, so it is offered Start over instead.
- **The deck checks again when you choose.** Restore and Start over each check the item again at the moment they act, not only when the list was read: the worktree must still be there, and no newer agent may be working in the same folder, however that folder is spelled (a link to it, or a path through `..`). Start over is also refused while the item's branch has an open pull request, since the new agent would repeat its task beside it; Restore only mentions the pull request, since the restored agent may be the one working on it.
- **Start over starts a new conversation.** Start over is refused, and the new agent is stopped before it is sent anything, when the deck finds it would not start in a new conversation: for example when its command, or a script of yours that starts the agent by its name, continues or resumes an earlier conversation (such as `--continue`, `--resume` or `codex resume`), or when the agent is started by its full path. Remove that option from the command, or restore the agent instead. The deck checks only the agent it starts first, not a program your command starts after it, and it does not check Antigravity or a plain shell.
- **One restore at a time, even with two decks.** Restore and Start over act one at a time for each state folder: while one is starting its agent, another one, from any client or from another deck that shares the state folder, is refused with `Refused: another restore or start over is in progress. …` and starts nothing. Asking what a restore would do is not refused because another restore is in progress, though it can be refused for other reasons: for example, when it asks about the agent that restore is bringing back, or about an agent of the same kind while that restore is starting its agent.
- **One agent per conversation, even with two decks.** Restoring the same agent, or two agents that were in one conversation, from two clients or from two decks that share a state folder, at once or one after the other, brings back one of them; the other is refused while the restored agent runs. If the deck could not confirm that an agent it stopped is gone, no agent of any item is restored into a conversation the deck knows that agent may be in until it is gone, and when the deck does not know which conversation that is, no agent of the same kind is restored until then. The deck writes this down in its state folder before it starts the agent, and starts nothing when it cannot (`Refused: the deck could not start the agent.`), so it holds for other decks sharing that folder and after a restart.
- **If the restart note cannot be sent, nothing is restored.** The deck checks that the restored agent's message can be delivered before it starts the agent. If the message still cannot be sent once the agent is back, the deck stops the agent again, and the item stays listed so you can try again.

### When an agent is not restored

The deck checks again when you confirm. When a check fails it starts nothing, and when the agent it started did not come back in its conversation it stops that agent before sending it anything. The answer says why, in words such as these:

| What it says | What it means | What to do |
|---|---|---|
| The agent cannot be restored with its conversation yet | The agent is one the table above marks "Not yet", or a plain shell. | Use **Start over in this worktree**. |
| The deck does not know which conversation the agent was in | The agent stopped before it reported its conversation, or it is an OpenCode agent that an earlier version of the deck started. | Use Start over. |
| The deck has no record of how the agent was started | The agent was started by an earlier version of the deck, which did not record its command. | Dismiss the item, and start the agent yourself in the folder it was working in. |
| An older version of the deck started this agent | That version did not record what the deck needs to check that the old agent has stopped, so it is not brought back with its conversation. | Use Start over, or dismiss the item. |
| The deck already brought this agent back | An earlier restore or Start over brought this agent back, and another agent of the same item is still stopped, so the item stays listed. | Restore or start over the other agent, or dismiss the item. |
| The deck cannot confirm the old agent has stopped | The agent was started by an earlier version of the deck, which did not record what the deck needs to check, or your system did not let the deck look at the old agent's processes. | Use Start over, or dismiss the item. |
| The old agent is still running | A process of the stopped agent is still running, and a second copy would write to the same conversation. | Stop that process, then restore again. |
| The agent's folder was moved, is gone, or others can write to it | The deck starts an agent only in the folder it was working in, and only when no other user can change that folder. An agent started through a symlink is not started where that symlink points now if it points at another folder; a restore of it says `Refused: the agent's folder was moved away, or its path now leads to a different folder.` On filesystems that record when a folder was created, such as ext4, Btrfs and APFS, a folder that was deleted and created again at the same path counts as a different folder too. On filesystems such as ext4, XFS, Btrfs and APFS, restarting the computer does not by itself make a folder count as moved. This check covers agents started by this version of the deck: an agent stopped under an earlier version is restored in whatever folder its path leads to now. | Move the original folder back to its path, point the symlink back at it, or remove the write access others have, then restore again. A folder that was deleted and created again is refused on those filesystems: dismiss the item and start the agent yourself in the new folder. Otherwise dismiss the item. For an agent stopped under an earlier version of the deck, check where its folder's path leads before you restore it. |
| The deck does not know which folder the agent ran in | The record of how the agent was started names no folder, so the deck has nowhere safe to start it. | Dismiss the item, and start the agent yourself in the right folder. |
| The restart did not stop this agent | The item is listed for a report nobody received, but its agent finished on its own or is still running, so there is nothing to bring back. | Read the report, then dismiss the item. |
| The deck tried to restore the agent's conversation and could not | An earlier restore of this agent did not bring its conversation back, so only Start over is offered now. | Use Start over, or dismiss the item. |
| This agent is already being restored or started over | Another restore or start-over of the same agent, from this or another client, has not finished yet. | Wait for it, then list the interrupted work again. |
| Another agent is in this conversation now | An agent the deck runs, such as a copy of this one you restored from another item, is in the same conversation, or is being restored into it, or an agent the deck could not confirm it stopped may still be. When the deck does not know which conversation that stopped agent is in, every restore of an agent of the same kind is refused this way until it is gone. | Stop that agent first, or use Start over. If it keeps happening once you stopped it, the [deck log](troubleshooting.md#enabling-debug-logs) names the pane and process the deck is still waiting on. |
| Too many restores are waiting | Many restores are running at once, or are waiting for their agents to start. | Try again in a minute. |
| The deck could not start the agent | The agent's command could not be started, or the deck could not write to its state folder the note it keeps before starting an agent, so nothing was started. | Try again. If it keeps happening, check that the deck's state folder has free space and can be written to, and read the [deck log](troubleshooting.md#enabling-debug-logs). |
| Another restore or start over is in progress | Another restore or start over, from this or another client, or from another deck sharing the state folder, is starting its agent now. One acts at a time. | Wait for that restore to finish, then try again. A restore holds this turn only while it runs, which can take as long as its agent takes to come back. |
| The unit's saved task is not there | Start over gives a dispatched unit its saved task again, and the file in the worktree's `.dot-agent-deck` folder is gone. | Start the agent yourself and give it the task, or dismiss the item. |
| The deck could not confirm that the agent started a new conversation | Start over started the agent, but the deck could not check how it was started: its command calls it by full path, a script replaced `PATH`, Claude Code came back in another conversation than the new one or reported none in time, or another agent came back in its earlier conversation. The deck stopped it before sending it anything. | Start the agent yourself, or dismiss the item. |
| The agent's command reopens an earlier conversation | The agent's command, or a script it runs, starts it with an option that continues, resumes or opens a conversation, such as `claude --continue` or `codex resume --last`, so starting it again would not start fresh. Any agent it started is stopped before it is sent anything. | Start the agent yourself without that option, or dismiss the item. |
| The deck could not confirm that all of it stopped | The deck stopped an agent it had just started (a restore that did not take, an agent that started but could not be added to the deck, or a start over in the old conversation), and part of it may still be running. | Find and stop that agent's processes, then try again. Until they are gone, the deck refuses to restore or start over this agent, and to restore any agent into a conversation that agent may be in. |
| Newer work is running in this agent's folder | Another agent the deck runs now was started in the same folder, such as a saved pane the TUI started fresh when it started. An agent that worked beside this one in that folder before the restart, and was brought back, does not count. | Stop that agent first, so two agents do not work in one folder, then try again. |
| Its branch has an open pull request | Start over would start the agent's task again beside the pull request it already opened. | Restore the agent with its conversation instead, or close the pull request first. |
| The deck's inbox cannot take the restart note now | The deck's message queue is full or its size limit is smaller than the restart note, so it started nothing. | Try again in a minute. |
| The agent came back, but the deck could not give it its restart note | The agent did not get the message telling it the deck restarted, so the deck stopped it again. | Try again. The item is still listed. |
| The agent started over, but the deck could not give it its saved task | The dispatched unit started again, but the message carrying its task could not be delivered, so the deck stopped it rather than leave it with nothing to do. | Try again. The item is still listed. |
| The agent started, but the deck could not record it | The deck could not write down which agent took the stopped one's place, so it stopped the new agent again. | Try again. The item is still listed. If it keeps happening, check that the deck's state folder has free space. |
| The request named an agent twice, named too many agents, or used an id that is too long | The `--agent` options repeat an agent, or name more agents than an item has. | Name each agent once. |
| The deck daemon was restarted or replaced while you were answering | From a shell, the deck that answered the question is not the one running now, so nothing was started. | Run the command again. |
| The agent came back without its conversation | The agent started, but not in its earlier conversation: its command calls it by full path, a script replaced `PATH` or dropped the arguments, the agent could not find the conversation, or it exited. The deck stopped it before sending it anything. | See the list of ways of starting an agent that cannot be restored, above. Use Start over. If none of those applies and the [deck log](troubleshooting.md#enabling-debug-logs) was on, it says why the agent did not come back; include it when you report the problem. |
| The worktree is no longer there | Start over runs in the item's worktree, which is gone. | Dismiss the item. |
| The saved task cannot be read safely | A dispatched unit's saved task file was replaced by a link, or others can read or change it. | Check the file in the worktree's `.dot-agent-deck` folder, or start the agent yourself. |
| An older version of the deck started this team member without recording its role, so it cannot come back in its team. | The orchestration or unit was started by a deck version that did not bring teams back after a restart. | Reclaim or dismiss it, and start the orchestration again. |
| The deck could not read its whole work journal or all its records of how agents were started | Part of the record restoring is checked against could not be read, or was written by a newer version of the deck. | Try again later. After going back to an older version of the deck, upgrade again to restore. |

## Agents can list, not change

An agent running in one of the deck's panes can run `interrupted list` and `interrupted show`, so a dispatcher can tell you what a restart left behind. Reclaiming, dismissing, restoring, starting over and sending a saved task are left to you: from an agent's pane they are refused with `Refused: this request came from an agent in a deck pane, …`. Do them from the TUI, the desktop app or a terminal that is not one of the deck's panes.

Reclaiming, dismissing, restoring, starting over and sending a saved task are refused for anything running in one of the deck's panes, even a command started with the pane's `DOT_AGENT_DECK_*` variables removed. That includes a plain shell you opened in a deck pane, and a TUI or desktop app you started from one: pressing Reclaim, Dismiss, Restore, Start over or Send saved task there shows the same `Refused: this request came from an agent in a deck pane, …` and changes nothing, and from a shell the command prints it and exits 1. They are refused the same way when the deck cannot read which program sent the request, which other panes starting at that same moment can rarely cause; try again once the other panes have finished starting. Use a TUI or the desktop app you started outside the deck's panes, or a terminal of your own. Rarely, a program that is still running after you closed the terminal you started it from is refused the same way. That can be a command, or a TUI or desktop app you started from that terminal, whose Reclaim, Dismiss, Restore, Start over and Send saved task then show the same refusal. Run the command again from another terminal outside the deck's panes, or quit the TUI or desktop app and start it again from such a terminal. A TUI or desktop app attached to a different deck than the one whose pane it runs in is not affected, and neither is a remote deck you reach with `connect`.

## Differences between the clients

- The TUI shows the interrupted work of the one daemon it is attached to. The desktop app shows a banner for each daemon on its dashboard, and `I` and "show interrupted work" ask you to pick one when several have interrupted work.
- With several daemons' banners on the dashboard, the desktop app's `X` hides none of them; use the **Hide** button of the one you mean.
- The TUI's `I`, `X` and `T` (Send saved task) can be rebound in `keybindings.toml`; the desktop app's keys are fixed. The TUI's `T` sends the selected card's saved task; the desktop app's dashboard has no selected row, so its `T` sends the one task that is waiting, and with several you use the button on the row you mean.
- Voice control is in the desktop app only.

## When something goes wrong

| Symptom | Cause | What to do |
|---|---|---|
| `The running deck daemon does not support interrupted work. …` (exit 2), and the TUI and the desktop app show no row or banner | The daemon was started by an older version of the deck. | Finish or stop the agents it runs, since stopping it stops them, then stop it with `dot-agent-deck daemon restart`. That command only stops the daemon: start the new one by opening the TUI, pressing **Start daemon** in the desktop app, or running `dot-agent-deck daemon serve` where nothing else starts it ([Recycling the daemon](troubleshooting.md#recycling-the-daemon)). |
| `… was not started: The deck did not start this agent from the saved workspace, because it is or may be listed in Interrupted work. …` when the TUI starts | The agent is listed in Interrupted work, or the list or the deck's records of how agents were started could not be read, so the deck could not tell. With the [deck log](troubleshooting.md#enabling-debug-logs) on, the TUI says why it could not read the list. | Open Interrupted work (`I`) and restore the agent or start it over. If it is not listed there, start it yourself with a new pane. |
| An agent did not come back after a restart | The notice names it under `Not brought back`, or it was never brought back because of one of the cases in [When nothing comes back on its own](#when-nothing-comes-back-on-its-own). | Open Interrupted work (`I`) and the item's details, which say whether the agent can be restored by hand and, if not, why. Restore it by hand (`s`, or **Restore** in the desktop app) when the details offer it, or use Start over; otherwise follow [When an agent is not restored](#when-an-agent-is-not-restored). |
| `The deck stopped unexpectedly soon after it last restored agents, so this time it did not bring them back. …` | The daemon stopped unexpectedly while it was bringing agents back, or within five minutes after. | Look at the listed agents before restoring them by hand. If restoring one stops the deck again, leave it listed and report the problem with the [deck log](troubleshooting.md#enabling-debug-logs). |
| `The deck could not read its config file, so it does not bring agents back on its own until the file is fixed. …` | `config.toml` exists but could not be read, so the deck could not tell whether you turned bringing agents back off. | Fix `config.toml`; with the [deck log](troubleshooting.md#enabling-debug-logs) on, the daemon says what in it could not be read. Then restore the listed agents by hand. |
| `The deck could not read its record of earlier restarts, so it does not bring agents back on its own. …` | Part of the deck's record of what earlier starts brought back is unreadable, for example a file in the `auto-restore` folder of the deck's state folder that was edited or damaged. | Restore the listed agents by hand. If it keeps happening, report it with the [deck log](troubleshooting.md#enabling-debug-logs), which names the file. |
| A restored agent does nothing | It is waiting for you, as the restart message asked it to. | Read its pane, then tell it to continue. |
| An agent started working on its own right after the restart | Something the deck does not see gives it a task: a script of yours with the agent's name that adds one, a pipe, or an agent started by its full path. | Stop it if you do not want it to run that task again. To keep it from happening after the next restart, start such agents without it and send the task as a message, or turn off bringing agents back ([Turn off bringing agents back](#turn-off-bringing-agents-back)). |
| `The deck could not check whether a stop is safe, so it stopped nothing. …` when you press **Stop** in the TUI | The daemon did not answer the question the TUI asks first. | Try again, or run `dot-agent-deck daemon stop --force` if you accept that its agents stop. |
| A started-over agent sits at its prompt | The deck started it over without its conversation and sent it nothing, not even a dispatched unit's saved task. | Read its branch, then use [Send saved task](#send-saved-task) or tell it what to do. |
| `The deck is bringing this agent back after its restart.` when you start an agent | The deck is bringing back an agent with the same command in the same folder. | Wait for the notice to say what came back; the agent appears on its own. |
| `daemon stop`, the TUI's **Stop** or **Stop daemon** refuses and names agents | Those agents would start over or not come back after the restart. | Close the ones you are done with, or run `dot-agent-deck daemon stop --force` if you accept that they start over or stay listed. |
| `This agent is already back after the deck restarted.` when the TUI starts | The deck brought the agent back on its own, and the TUI's saved session holds the same agent. | Nothing to do: the agent the deck brought back is the one on your dashboard. |
| `No deck daemon is running.` (exit 3) | Nothing is listening on the deck's socket. | Start the deck, or point `DOT_AGENT_DECK_ATTACH_SOCKET` at the daemon you mean. |
| `The deck could not read its whole work journal, so an item may be missing or out of date.` | Part of the record the list is built from could not be read. | The list shows what could be read. While the deck cannot read its whole work journal, reclaim and dismiss are refused with `Refused: the deck could not read its whole work journal, …` and change nothing. Try again later, since a later read can succeed. If the refusal persists, you can still clean up an item's worktree and branch yourself with Git: first copy out anything you want to keep, including files Git ignores, then run `git worktree remove <worktree>` from the repository, and `git branch -D <branch>` only if you no longer need the branch's commits. This does not take the item off the list. To report the problem, include the [deck log](troubleshooting.md#enabling-debug-logs). |
| `The list could not be refreshed, so it may be out of date.`, followed by why | The TUI or the desktop app asked the daemon for the list again and got no answer, so it still shows the list from the last answer. | Items may since have been reclaimed, dismissed or added. Close the list and open it again to ask once more; the sentence goes away when the daemon answers. If it keeps failing, check that the daemon is running (`dot-agent-deck daemon status`). |
| `pull request unknown` | The GitHub CLI is not installed or signed in, or did not answer in time. | Check `gh auth status`. Reclaim does not depend on it. |
| `No interrupted item has that id, name or branch.` | Nothing listed matches what you typed, or another client has since dismissed or reclaimed it. | Run `interrupted list` and use the id it prints. |
| `More than one interrupted item matches; use the item's id.` | The name or branch you typed belongs to several items. | Use the item's id. |
| `close <name>` answers `unknown-unit` after a restart | The unit did not come back with the dispatcher that started it, so `close` cannot reach it. | Find the unit in `interrupted list`, and reclaim or dismiss it there. |
