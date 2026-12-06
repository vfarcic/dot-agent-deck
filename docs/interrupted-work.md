# Interrupted Work

When the daemon of DOT Deck (`dot-agent-deck`) restarts, the agents it was running stop. As soon as it runs again, the deck brings back on its own the agents it can: one it can restore with its conversation, such as Claude Code, comes back in it and waits for you, and one it cannot yet restore that way starts over in its folder. Orchestrations and dispatched units come back as teams ([Teams after a restart](#teams-after-a-restart)). Everything else stays behind with its branch, worktree and reports in **Interrupted work**: open it on the desktop app's dashboard, press `I` in the TUI, or run `dot-agent-deck interrupted list` to see it, restore an agent, reclaim worktrees you no longer need and read reports nobody received.

The TUI, the desktop app and the `dot-agent-deck interrupted` command show the same list with the same words. Bringing a listed agent back by hand is on [Restore an Agent](interrupted-work-restore.md).

## What comes back on its own

Each restart counts: the daemon crashed, you stopped it with `dot-agent-deck daemon stop` or the TUI's **Stop**, you ran `daemon restart`, an upgrade restarted it, or you pressed **Replace daemon** in the desktop app. When the daemon starts again, it brings back each agent that ran (an agent you started yourself, a dispatched unit's agents and an orchestration's roles), one after another, oldest first, whether or not a client is open.

- **Back with its conversation, waiting for you.** An agent that can be restored with its conversation ([Which agents can be restored](interrupted-work-restore.md#which-agents-can-be-restored)) comes back the way **Restore only** brings it back: in its conversation, told that the deck restarted, and asked to do nothing until you tell it to continue. Read its pane, and tell it to continue when you are ready.
- **Started over without its conversation.** An agent of a kind the deck cannot yet restore with its conversation, such as Devin, is started again in its folder with the command it was started with, as a new agent, when that command is the agent's program by itself. The deck sends it nothing: no restart message, and a dispatched unit is not sent its saved task either. Read the branch, then use [Send saved task](#send-saved-task) or tell it what to do yourself.
- **Not brought back.** Everything else stays listed in Interrupted work, for you to restore by hand, reclaim or dismiss: a pane started without an agent, such as a plain shell, even when you ran an agent in it; an agent that had not yet reported its conversation; an agent an older version of the deck started, including an orchestration's role; an agent whose earlier restore did not bring its conversation back; an agent whose command gives it a task; an agent warned that it was started outside the deck's launcher ([Warned while it runs](interrupted-work-restore.md#warned-while-it-runs)); and an agent a check refused, for example because its folder was moved or newer work runs in it ([When an agent is not restored](interrupted-work-restore.md#when-an-agent-is-not-restored)).

An agent the deck brings back waits for you, whether it came back with its conversation or started over. The deck decides that from the agent's command and the options its program on `PATH` is started with, so it does not see a task that a script of yours adds, that your command sends by other means such as a pipe, or that reaches an agent started by its full path. The deck itself starts agents with a command that gives them no task and sends the task as a message.

A restored or started-over agent appears as a new agent under the same name, a card in the TUI and a row on the desktop app's dashboard. Its item leaves the list once every agent of it is back, unless the item holds a report nobody read, which stays listed with it ([Reports nobody received](#reports-nobody-received)). Two agents that were working side by side in one folder both come back.

**Closing an agent is how you keep it from coming back.** An agent you closed is finished, not interrupted, so a restart does not bring it back. Stopping the deck on purpose, with `daemon stop` or the TUI's **Stop**, still brings its agents back on the next start; close the ones you are done with first.

### Teams after a restart

An orchestration comes back as a team: each role that comes back is in its seat in its orchestration, shown as the orchestration's tab in the TUI and in the orchestration's group on the desktop app's dashboard, and a dispatched unit's agents come back the same way. Each member waits for you like any agent the deck brings back, and the deck sends none of them a task or a report again.

- **Reports still reach the right agent.** A worker still reports to its orchestrator, and a unit to the agent that dispatched it, once that agent is back too, even when you restore the members one at a time. A task a worker was given before the restart keeps its id, so when you tell the worker to continue, its report for that task reaches the restored orchestrator, and the orchestrator can delegate new tasks as before. A unit keeps its id and its name, so `dot-agent-deck close` still finds it, and no agent but the one that dispatched it can close it, including once the unit has reported before that agent came back. A report sent while the agent it goes to is not back yet is kept and listed with its work in Interrupted work. A unit an older version of the deck dispatched, which did not record which agent dispatched it, comes back with no dispatcher: no agent receives its report or can close it, its report is kept and listed with its work, and you close or dismiss it yourself.
- **Each member that comes back with its conversation is told who it is now.** The message a restored role or unit gets says the pane it runs in now, its role and orchestration, who it reports to (its orchestrator's role, or the name of the agent that dispatched the unit), and which task or unit is still open because its `work-done` report has not arrived, to be sent once the agent is told to continue, or that none is. For a unit an older version of the deck dispatched, it says that the unit's dispatcher cannot be identified and that its report is kept for you. A restored orchestrator is told which tasks it is still waiting for, and from which role. After **Restore only** (always, for an automatic restore), the message also asks the agent to wait for you before it does anything.
- **Only tasks and units carry over.** A reply that names any other message sent before the restart is refused, as it was before.
- **A worker that starts fresh for each task** (`clear = true` on its role) comes back like any other agent when it was working on a task, with its conversation if its agent can be restored with one, so it can finish it, and is started over without its conversation when it was between tasks, as it would have been for its next task, whichever agent it runs.
- **Reports nobody read are counted, not delivered.** A report sent to an orchestrator or a dispatcher that the restart stopped before it read the report is not delivered to the restored agent. The message the restored agent gets says how many reports were kept, and each one stays listed with the work that sent it in Interrupted work ([Reports nobody received](#reports-nobody-received)), where `dot-agent-deck interrupted show` shows it.
- **A team an older version of the deck started** does not come back as a team: that version did not record each member's role, so its members are listed with `An older version of the deck started this team member without recording its role, so it cannot come back in its team.` Reclaim or dismiss it, and start the orchestration again.

Teams follow the same rules as single agents for which agents come back with their conversation ([Which agents can be restored](interrupted-work-restore.md#which-agents-can-be-restored)): a member whose agent cannot be restored with its conversation, such as Devin, starts over in its seat, and its orchestrator or dispatcher is told nothing about it.

### What you see after the restart

The desktop app and the TUI show a notice saying what the restart did, with the same words: in the TUI it is the row above the footer, in the desktop app the notice in the corner.

> The deck restarted. Back with their conversations, waiting for you: coder, api-fix. Started over without their conversations: reviewer. reviewer: The agent cannot be restored with its conversation yet. Not brought back: docs-writer — see Interrupted work. docs-writer: The deck tried to restore the agent's conversation and could not.

- Each agent is named by its card's label, and only the parts that apply are shown. For agents that were started over or not brought back, the notice says why. An item's details in Interrupted work say the same under the agent.
- While the deck is still bringing agents back, the notice says `Bringing agents back after the restart…` and fills in as each agent comes back.
- When a started-over unit's saved task was not sent, the TUI's notice adds `Its saved task was not sent. Select its card and press T to send it.`
- When the restart left work behind, the notice also says how many interrupted items there are.
- In the desktop app, close it with its `×`; in the TUI, `a` shows the whole notice and `c` dismisses it. The notice stays until you dismiss it. If the daemon restarts again before you do, the new restart's outcomes are added beside the earlier ones (in the TUI in the same notice, in the desktop app as a notice of their own).

From a shell, `dot-agent-deck interrupted list` prints the notice's words for the running daemon's last restart above the list, also when nothing is left listed, and `dot-agent-deck interrupted show <id>` prints the same line under each agent the deck started over or did not bring back. If that status cannot be read, for example because the daemon did not answer in time or was restarted after `show` read the item, `show` prints the item with `After-restart status could not be read.` under it instead; with a daemon from an older version that does not report the status, it prints the item with no status line.

The CLI shows only that restart, not the earlier ones the desktop app or the TUI may still show beside it, and dismissing the notice in the desktop app or the TUI does not remove it from the CLI's output, which shows it for as long as that daemon runs. Where the TUI says to press `T` for a saved task that was not sent, both say `Its saved task was not sent.` and name the command that sends it, `dot-agent-deck send-saved-task <agent-id>`, with the new agent's id: `interrupted list` under the notice, after the agent's name, and `interrupted show` under the agent.

While the deck is bringing an agent back, starting the same command in the same folder yourself is refused with `The deck is bringing this agent back after its restart.`, so you do not end up with two copies.

**When the TUI starts again after a restart**, it starts the panes of your last session, except the agents the deck brought back or left listed in Interrupted work; plain shell panes (a pane with no command, or whose command is only a shell's name, such as `bash`) still start. Starting a saved agent the deck already brought back is refused with `This agent is already back after the deck restarted.`, and one that is or may be listed with `The deck did not start this agent from the saved workspace, because it is or may be listed in Interrupted work. Open Interrupted work to restore it or start it over.` If the TUI cannot read the list as it starts, it leaves out the dashboard's agent panes and names each one; when it cannot list the new deck's agents at all, the status line says `Saved workspace not restored: the daemon's agents could not be listed`. Start any pane that is missing yourself.

### Saved orchestration tabs after a restart

When the TUI applies the saved workspace as it starts, it does not open a saved orchestration tab again when the deck brought that team back or lists it in Interrupted work, as an orchestration or as a dispatched unit: the restored team's tab is shown instead, or you restore it from the list.

- **How a team is matched to its tab.** A team the deck brought back is matched to its saved tab by its folder, its orchestration's name and the tab's title, so two tabs of one orchestration in one folder that you titled apart are told apart, and so are two orchestrations in one folder under the same title. A team listed in Interrupted work is matched by its orchestration's name and its folder (a dispatched unit by its folder alone), whatever the tab's title.
- **When the TUI cannot tell, it holds the tab back.** When the TUI cannot ask the daemon, cannot read its list in time, or gets a list too incomplete to tell whether the team is in it, it does not open the saved tab either: nothing of the team is started and its prompt is not sent. It names the team on its status line, which shows it only briefly after the TUI starts, and prints the full warning when you quit; look for the team in Interrupted work.
- **The tab stays in your saved session** until the team is started again, the daemon has it, or you open the same team under the same title yourself and later close that tab, also when you close what is left of the tab after its orchestrator stopped or after a close that could not stop every agent. That holds also when you reattach to a deck that is still running or the TUI starts only your missing shells. So a held team is started on a later start once the daemon can say it does not have it; if the daemon has the team by then, its tab is shown instead. With two TUIs open on one deck at once, both may start it.
- **Two teams saved alike**, in one folder with one configuration and title: each team the deck has stands for one of them, whether its tab is open, it is listed in Interrupted work, or both, because the deck brought it back only partly. The other stays in your saved session, and closing the tab removes only one. When the deck has the team only once, or the TUI cannot tell whether a listed team is the one whose tab is open, for example with a daemon from an earlier version of the deck, the TUI names the other on its status line as a team it did not start again, as above.
- **A problem that can go away keeps the team, with a warning**: its project folder or configuration file is missing, its configuration file cannot be read, its commands' approval cannot be checked or recorded (or the deck is a version that cannot ask you to approve them), or its tab fails to start in a way the deck is sure started none of its agents. Nothing of it is started then, and a later start tries it again. Declining the approval prompt keeps it for the next start too.
- **A team that changed or partly started is removed** from your saved session, with a warning that says why, when the team is no longer in the project's configuration, its roles changed, it now points at another folder, or its tab failed to start after part of the team had started, or may have started, such as when the deck started an agent but could not hand it its first prompt, lost track of an agent while starting it, or runs an older version that cannot say whether it started one: starting it again could repeat the work that part already began, so start it yourself if you still need it.

The TUI opens the saved tab again and sends its orchestrator the saved prompt again only when the deck did neither, such as for a team whose members an older version of the deck started without recording their roles, or with a daemon from a deck version that does not bring teams back. Check the branch before you let it work. The desktop app saves no workspace, so it does not do this.

### Send saved task

A dispatched unit that the deck started over after a restart was not sent its saved task. When you have read what its branch already holds and want the unit to carry on with that task, send it:

- **Desktop app**: press **Send saved task** on the agent's row on the dashboard, or press `T` on the dashboard when one agent has a saved task waiting; with several, `T` sends none and says `Several agents have a saved task waiting. Send one with the Send saved task button on its row.` Once the task is sent, the row says `Saved task sent.` and the button stays greyed out.
- **TUI**: select the agent's card and press `T` (`send_saved_task` in `keybindings.toml`, see [Keyboard Shortcuts](keyboard-shortcuts.md#actions-and-defaults)). The status line says `Saved task sent.`
- **Voice**: say **"send saved task"**, or name the agent, such as "send fix-login its saved task" ([Voice Control](desktop/voice-commands.md#interrupted-work)). Nothing is sent while a dialog is open over the dashboard.
- **From a shell**: `dot-agent-deck send-saved-task <agent-id>`, with the agent's id as `dot-agent-deck daemon status` prints it. It exits 0 when the task was sent, 1 when it was refused or failed, 2 when the running daemon cannot send saved tasks, and 3 when no deck daemon is running.

The task is sent once, to the agent the deck started over. Send saved task is offered until the agent exits or the daemon restarts again.

- An agent with no task waiting is refused with `Refused: this agent has no saved task waiting to be sent.`
- If the deck restarted since the agent was shown, nothing is sent: `Refused: the deck restarted since this agent was shown, so its saved task was not sent. Look at the agent again and send it from there.`
- If the agent exits by itself, or the daemon stops or restarts, before its task was sent, the unit is listed in Interrupted work again, and starting it over there gives it its saved task. If you close that agent yourself, the unit stays closed.
- If the deck says `The deck could not send the saved task. Give it to the agent yourself.` or that it could not record the send, the task is in the worktree's `.dot-agent-deck` folder, in the `dispatch-task-*.md` file, for you to give to the agent.
- If the daemon stops while it is sending the task, and afterwards the unit is not listed in Interrupted work, look in the agent's pane for whether the task arrived; if it did not, give the agent the task from that same `dispatch-task-*.md` file.

Like restoring, sending a saved task is for you to do: from an agent's pane it is refused ([Agents can list, not change](#agents-can-list-not-change)).

### When nothing comes back on its own

- **The deck stopped unexpectedly soon after it brought agents back.** If the daemon stops unexpectedly while it is bringing agents back, or within five minutes after, an agent it brought back may be what stopped it. So on its next start it brings nothing back, and the notice says `The deck stopped unexpectedly soon after it last restored agents, so this time it did not bring them back. They are listed in Interrupted work.` Look at those agents before you restore them by hand; the deck does not try them again on its own. A stop you asked for does not count, and neither does a crash more than five minutes after the agents came back.
- **You stopped the deck while it was bringing agents back.** If you stop the deck while it is still bringing agents back, the agents it had not begun to bring back come back at its next start. That includes the rest of a team it had partly brought back: they return to the team's tab beside the members already back, and a worker's report still reaches its orchestrator. An agent it was bringing back at the moment you stopped it may instead stay listed in Interrupted work for you to restore by hand.
- **The computer restarted.** After a reboot, the agents that ran before it are not brought back on its own, and neither is an agent when the deck cannot tell whether the computer restarted since it ran. They stay in Interrupted work with `The computer restarted since this agent ran, so the deck did not bring it back.`; restore the ones you want by hand.
- **The agent's command gives it a task.** An agent whose command gives it a task or runs it without you, such as `claude "fix the login tests"`, `claude -p …`, `codex exec …` or `opencode run "…"`, is not brought back on its own, since it would run that task again. It is listed with `The agent's command gives it a task or runs it without you, so the deck did not bring it back on its own: that would run the task again. Restore it yourself if you want it to.` For OpenCode, any argument counts as a task except `--model`, `--agent`, `--log-level`, `--print-logs` and `--standalone`; for Pi, any except `--provider`, `--model`, `--thinking` and `--approve`; for Antigravity, any except `--model`, `--effort`, `--mode`, `--add-dir`, `--log-file`, `--sandbox` and `--dangerously-skip-permissions`. For an agent whose options the deck does not know, such as Devin, any option or argument counts, so only the bare program, such as `devin`, is started over on its own.
- **The deck cannot tell whether the agent's old process stopped**: `The deck cannot tell whether this agent's old process is gone, so it did not start the agent over on its own. Start it over yourself once you know it has stopped.`
- **The deck could not read its config file.** When `config.toml` exists but cannot be read, for example after an edit left a typo in it, the deck cannot tell whether you turned bringing agents back off, so it brings nothing back and says `The deck could not read its config file, so it does not bring agents back on its own until the file is fixed. They are listed in Interrupted work.` Fix the file, or decide with `DOT_AGENT_DECK_AUTO_RESTORE` ([Turn off bringing agents back](#turn-off-bringing-agents-back)). With no `config.toml` at all, agents come back as usual.
- **The deck could not read its record of earlier restarts**: it brings nothing back and says `The deck could not read its record of earlier restarts, so it does not bring agents back on its own. They are listed in Interrupted work.`
- **You turned it off** ([Turn off bringing agents back](#turn-off-bringing-agents-back)). The notice then names the stopped agents, `The deck restarted; these agents were stopped: …`, and they stay listed.
- **The first start of a deck version that brings agents back** brings back only the agents the latest restart stopped. Work interrupted earlier stays listed.
- **An agent the deck tried once is not tried again** after a later restart. At most 64 agents come back after one restart, and the rest stay listed.
- **Native Windows**, which the deck does not run on, brings nothing back.

### Turn off bringing agents back

Agents come back on their own by default. To leave every interrupted agent in the list for you to restore by hand instead, set `restore_after_restart` to `false` in the `[daemon]` table of `config.toml`:

```bash
dot-agent-deck config set daemon.restore_after_restart false
```

The daemon reads it each time it starts, so the next restart follows it; for a remote daemon, set it on that host. `DOT_AGENT_DECK_AUTO_RESTORE=off` (or `0`, `false`, `no`) in the daemon's environment turns it off too, and `on` (or `1`, `true`, `yes`) turns it on; either wins over the file ([Configuration](configuration.md#configtoml-reference)). If `config.toml` cannot be read, nothing comes back on its own until you fix it or set the variable.

### Before you stop, restart or upgrade

Before a restart stops agents, the deck says what will become of each one once the daemon starts again, with one of three phrases after its name: `back with its conversation, waiting for you`, `starts over without its conversation; its saved task is not sent`, or `will not come back`. After the last two it says why, such as `reviewer — will not come back. It was started outside the deck's launcher.`

- **Desktop app**: the **Upgrade** and **Replace daemon** dialogs show the phrase beside each agent they list.
- **TUI**: the quit dialog lists them under `When the deck starts again after Stop:`, and the prompt the TUI shows when it finds a daemon from another version lists them under `Restarting to upgrade restarts these agents:`.
- **From a shell**: `dot-agent-deck remote upgrade` shows the phrase beside each agent it lists.

The prediction goes by what the deck can read now: a task a script of yours adds to the agent's command is seen only when the agent starts, and the agent is then left listed. When more than 64 agents are running, or the deck could not read its records or `config.toml`, it says each agent `will not come back`, and why. During an upgrade, the version being installed answers, since it is the one that brings agents back.

**Stopping waits only for agents that would lose work.** `dot-agent-deck daemon stop`, `daemon restart`, the desktop app's **Stop daemon** and the TUI's **Stop** refuse while an agent runs that would start over or not come back, and name those agents. A worker of a `clear = true` role that is between tasks does not hold the stop up when the deck would otherwise bring it back on its own, although it starts over, whichever agent it runs: it would have started fresh for its next task anyway. Apart from such a worker, the same goes for an orchestration's roles as for any agent: a role that comes back with its conversation no longer holds the stop up, and one that would start over or not come back, or whose agent has exited, does. A daemon from a deck version that does not bring teams back still refuses while any orchestration role runs.

When the desktop app's **Stop daemon** or the TUI's **Stop** is refused, the deck and its agents keep running, and both show the same `Stop refused` dialog: the refusal, each agent that holds it up with what would become of it, and `To stop anyway, run: dot-agent-deck daemon stop --force`. Neither app stops anyway by itself; run that command on the daemon's computer if you accept that those agents start over or stay listed. Press Enter or Esc in the TUI, or **OK** in the desktop app, to return. When the daemon does not answer whether a stop is safe, they stop nothing and say `The deck could not check whether a stop is safe, so it stopped nothing.`, followed by the same command.

An upgrade asks you before it restarts a daemon that runs agents; an upgrade with nobody to ask, such as `remote upgrade` without a terminal, keeps the old daemon running.

## What is listed

Each item is a piece of work that a restart stopped before it finished:

- **Units** that `dot-agent-deck dispatch` started, single agents and orchestrations alike, with the unit's branch (`agent/dispatch-<name>`) and worktree. A unit whose agent had started but had not yet received its task when the daemon stopped is listed too, and its worktree and branch are kept for it.
- **Orchestrations** you started from the desktop app or the TUI, or that a schedule started, as one item for the whole team.
- **Other agents**: agents you started yourself, or that a plain schedule started, in a folder of yours rather than in a worktree the deck created. They are listed in a group of their own, under **Other agents**.

Each item shows what the deck knows about it: its name, branch and worktree (a plain agent's folder), the dispatcher or schedule that started it, its last recorded step and when, and how far it got. When the deck can read them, it also shows the worktree's Git facts on one line: whether the worktree is still on disk, whether it has uncommitted changes, how many commits are on no remote, whether the branch still exists, and the state of the branch's pull request (`pull request open`, `merged`, `closed`, `no pull request`, or `pull request unknown` when the GitHub CLI could not tell, for example because it is not installed or signed in, or did not answer in time).

Work that finished, work you closed and work that is still running are listed only when they carry a report nobody received ([Reports nobody received](#reports-nobody-received)).

The list is not a permanent inventory. The deck forgets old work after a while, so older items can leave the list on their own, and their worktrees and branches stay on disk when they do. Reclaim what you no longer need while it is listed.

### Reports nobody received

A worker or a unit sends its report to the orchestrator or dispatcher that gave it the task. When that agent is no longer running, the deck keeps the report instead of handing it to whoever took its place, and lists it with the work that sent it. This happens after a restart, and also while the deck keeps running, for example when you closed the dispatcher before its unit reported.

Each kept report is shown with its id and `kept until <date>`, the day the deck deletes it. Open an item's details to read a report's text. Report text is written by an agent, so the deck shows it marked as untrusted, as it does everywhere else.

## Open the list

### TUI

When the daemon the TUI is attached to has interrupted work, a row above the footer says how many items there are, such as `3 interrupted items from before the restart`, with `[Show I]` and `[Hide X]`. In command mode, press `I` (or click `[Show I]`) to open the **Interrupted work** list, and `X` to hide the row; if you are typing in a pane, press `Ctrl+D` first. `I` asks the daemon again, so it also finds a report kept since the row was counted, and it opens the list whether or not the row is shown. Hiding the row is not saved: it comes back when the TUI attaches to a restarted daemon or is started again. If the daemon could not read its whole work journal, the row says `The deck could not read its whole work journal, so some interrupted work may not be listed.` instead, with the same buttons. After a restart, the notice that `a` opens also says how many interrupted items there are, and `I` opens their list from there.

The list shows its keys along its bottom:

| Key | Action |
|---|---|
| `j` / `k` or `Down` / `Up` | Select an item |
| `Enter` | Open the item's details; in the details, show the text of its kept reports |
| `n` / `p` | In the details, the next or previous page of reports, when an item has more than one page |
| `r` | **Reclaim** the selected unit or orchestration (asks first) |
| `d` | **Dismiss** the selected item |
| `D` | **Dismiss all** (asks first) |
| `s` | **Restore** the selected agent ([Restore an Agent](interrupted-work-restore.md#tui-and-desktop-app)) |
| `y` / `n` | Answer a reclaim or dismiss-all question |
| `Esc`, `q` or `I` | `I` closes from the item list; `Esc` or `q` return from an item's details or a question, then close from the list |
| `X` | Hide the row above the footer; the list stays open and nothing is dismissed |

You can rebind `I` and `X` in `keybindings.toml` (`interrupted_work` and `hide_interrupted_work`, see [Keyboard Shortcuts](keyboard-shortcuts.md#actions-and-defaults)); the keys inside the list are fixed.

### Desktop app

On the agent dashboard, each daemon that has interrupted work shows a banner in its section with the same words, such as `3 interrupted items from before the restart`, and **Show** and **Hide** buttons. **Show** opens that daemon's **Interrupted work** dialog. **Hide** hides the banner until the app connects to a restarted daemon or is started again. A daemon that could not read its whole work journal shows a banner saying so, with the same buttons. After a restart, the notice in the corner that names the stopped agents also says how many interrupted items there are, with a **Show** button.

You can also press `I` on the dashboard. It asks the daemons again before deciding. With one daemon connected, it opens that daemon's dialog; with several, it opens the dialog of the one that has interrupted work, or, when several have or may have it, the dashboard says which ones and you open the one you want from its banner. If a daemon could not be asked, the dashboard says so rather than that there is nothing. `X` hides the banner, as its **Hide** button does; with several banners on the dashboard, `X` hides none and you use the **Hide** of the one you mean.

In the dialog, click an item to select it, or use the same keys as the TUI: `j` / `k`, `Enter`, `n` / `p`, `r`, `d`, `D`, `s`, `y` / `n`, and `Esc`, `q` or `I` as in the TUI. `X` hides the daemon's banner behind the dialog and leaves the dialog open. In an item's details, its reports and a question, `j` / `k` scroll the dialog. The buttons along the dialog's bottom are **Details**, **Show reports**, **Next reports**, **Previous reports**, **Reclaim**, **Dismiss**, **Dismiss all**, **Back** and **Restore**.

By voice ([Voice Control](desktop/voice-commands.md#interrupted-work)), say:

- **"show interrupted work"** (or "what did the restart leave behind?") to open the dialog. With several daemons, name the one you mean, for example "show interrupted work on build box".
- **"reclaim the first one"**, or name the item, such as "reclaim fix-login". The app checks what reclaiming would do and reads the answer back; the reclaim itself waits for you to confirm on screen.
- **"dismiss the second one"** or **"dismiss all"**: the dialog asks, and you confirm on screen.
- **"show the details of the first one"**, **"show its reports"**, **"next reports"** and **"previous reports"** to read an item on screen. The app does not read them aloud.

### From a shell

```bash
dot-agent-deck interrupted list                 # every item, newest first, with its id
dot-agent-deck interrupted show <id>            # one item, with the text of its kept reports
dot-agent-deck interrupted reclaim <id>         # remove its worktree, keep its branch
dot-agent-deck interrupted dismiss <id>...      # stop listing these items
dot-agent-deck interrupted dismiss --all        # stop listing every item (asks first)
```

`<id>` is the id `list` prints, or the item's name or branch when only one item has it, or the end of its id. `interrupted restore` and `interrupted start-over` are on [Restore an Agent](interrupted-work-restore.md#from-a-shell).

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

**Reclaim** removes the item's worktree and keeps its branch, so the work you committed is still there and a pull request from it is untouched. It is offered for units and orchestrations, and it removes a worktree only when the deck created it for that work, as it does for a dispatched unit. A team you started in your own folder, a unit dispatched with `--dir` into a folder that already existed ([Dispatcher Mode → Continue work in an existing directory](dispatcher-mode.md#continue-work-in-an-existing-directory)) and a plain agent's folder are yours, so reclaim leaves them alone: dismiss those items instead.

> **Copy what you want to keep first.** Reclaim deletes the whole worktree folder, including the files Git ignores there, such as build output, local notes or a saved task. The branch keeps only what was committed.

The desktop app and the TUI first check what reclaiming would do and show it, such as `Reclaim would remove its worktree and keep its branch.`, and remove the worktree only when you answer `y` or click **Reclaim** to confirm. From a shell, `reclaim --dry-run` shows the same answer and `reclaim` acts on it. The item then leaves the list: `Reclaimed: its worktree was removed and its branch kept.` Commits on the branch that are on no remote do not stop a reclaim, since the branch keeps them; the deck tells you, for example `2 commits on its branch are on no remote; the branch keeps them.`, so you know to push them.

The deck keeps the worktree, removes nothing and says why when:

- it has uncommitted changes: commit or discard them, then reclaim it again;
- other worktrees or Git checkouts lie inside it, which it names: move or remove those first;
- the deck could not check for uncommitted changes or for checkouts inside it, or could not get its repository's worktree lock in time: reclaim it again;
- it was moved, replaced, created again by a later run or switched to another branch while it was being reclaimed: list the interrupted work again;
- Git could not remove it, or the removal did not finish in time (it may still be removed, and the deck records it if it is).

It refuses, also without removing anything, when the worktree is no longer on disk, is not a Git worktree, has a different branch checked out than the one the work started on, was not created by the deck, or still has an agent running in it, or when the deck cannot tell whether one is. It also refuses:

- an older item whose work was dispatched again at the same folder, since that worktree now holds the later run's work: `Refused: a later run used this worktree, …`. Dismiss the older item.
- a worktree it cannot confirm is still the item's, `Refused: the deck cannot confirm this worktree is still this item's, …`, such as one an older version of the deck created. Dismiss the item. If you no longer need the worktree, copy out anything you want to keep, then run `git worktree remove <worktree>` from the repository, or let `dot-agent-deck worktree reclaim` remove it once its pull request has merged ([Dispatcher Mode → Finish up](dispatcher-mode.md#finish-up)).

Reclaim does not delete the branch. A kept branch stops you dispatching a unit of the same name again; delete it with `git branch -D agent/dispatch-<name>` when you no longer need it.

## Dismiss

**Dismiss** takes an item off the list and changes nothing else: its worktree, branch and kept reports stay as they are, and the reports are still deleted on their `kept until` date. In the desktop app and the TUI, `d` and the **Dismiss** button dismiss the selected item at once; asking by voice shows a question first. **Dismiss all** asks first and dismisses exactly the items its question named, so an item that appears while you are answering is not swept up. From a shell, `dismiss --all` asks on the terminal, or dismisses without asking with `--yes`. A dismissal is saved: a dismissed item stays off the list after later restarts, in both clients.

If the daemon is restarted, stops answering or refuses partway through dismissing many items, the answer says how many items were not, or may not have been, dismissed, such as `1 more item may not have been dismissed: the deck daemon was replaced. List the interrupted work again.`; from a shell the command then exits 1. Open the list again to see what is left.

## Restore an agent

The deck brings most agents, teams included, back by itself after a restart ([What comes back on its own](#what-comes-back-on-its-own)). **Restore** is for the agents it left listed: it starts the agent again with the command it was started with, in the folder it was working in, and the agent continues the same conversation. Select the item and press `s` in the desktop app's dialog (or **Restore**) or in the TUI, say "restore the agent", or run `dot-agent-deck interrupted restore <id> --only`. You choose between **Restore and continue**, **Restore only** and, for an agent that cannot be restored with its conversation, **Start over in this worktree**. For an item with several agents, such as an orchestration, the desktop app and the TUI restore one agent at a time, and `interrupted restore` every agent that can be restored unless you name some with `--agent`; each comes back in its seat ([Teams after a restart](#teams-after-a-restart)).

The choices, the keys and commands, which agents can be restored, the warning an agent started outside the deck's launcher shows, and what each refusal means are on [Restore an Agent](interrupted-work-restore.md).

## Agents can list, not change

An agent running in one of the deck's panes can run `interrupted list` and `interrupted show`, so a dispatcher can tell you what a restart left behind. Reclaiming, dismissing, restoring, starting over and sending a saved task are left to you: from an agent's pane they are refused with `Refused: this request came from an agent in a deck pane, …`.

The refusal covers anything running in one of the deck's panes, even a command started with the pane's `DOT_AGENT_DECK_*` variables removed: a plain shell you opened in a deck pane, and a desktop app or TUI you started from one, are refused the same way, and from a shell the command exits 1. Use a desktop app or TUI you started outside the deck's panes, or a terminal of your own. A desktop app or TUI attached to a different deck than the one whose pane it runs in is not affected, and neither is a remote deck you reach with `connect`.

Rarely, the same refusal appears outside a pane: when the deck cannot read which program sent the request, which other panes starting at the same moment can cause (try again once they have started), or for a program still running after you closed the terminal you started it from (run the command again from another terminal, or restart the desktop app or TUI from one).

## Differences between the clients

- The TUI shows the interrupted work of the daemon it is attached to. The desktop app shows a banner for each daemon on its dashboard, and `I` and "show interrupted work" ask you to pick one when several have interrupted work.
- With several daemons' banners on the dashboard, the desktop app's `X` hides none of them; use the **Hide** button of the one you mean.
- The TUI's `I`, `X` and `T` (Send saved task) can be rebound in `keybindings.toml`; the desktop app's keys are fixed. The TUI's `T` sends the selected card's saved task; the desktop app's dashboard has no selected row, so its `T` sends the task that is waiting when there is one, and with several you use the button on the row you mean.
- Voice control is in the desktop app only.

## When something goes wrong

| Symptom | Cause | What to do |
|---|---|---|
| `The running deck daemon does not support interrupted work. …` (exit 2), and the desktop app and the TUI show no row or banner | The daemon was started by an older version of the deck. | Finish or stop the agents it runs, since stopping it stops them, then stop it with `dot-agent-deck daemon restart`. That command only stops the daemon: start the new one by opening the TUI, pressing **Start daemon** in the desktop app, or running `dot-agent-deck daemon serve` ([Recycling the daemon](troubleshooting.md#recycling-the-daemon)). |
| `… was not started: The deck did not start this agent from the saved workspace, because it is or may be listed in Interrupted work. …` when the TUI starts | The agent is listed in Interrupted work, or the list could not be read, so the deck could not tell. With the [deck log](troubleshooting.md#enabling-debug-logs) on, the TUI says why it could not read the list. | Open Interrupted work (`I`) and restore the agent or start it over. If it is not listed there, start it yourself with a new pane. |
| An agent did not come back after a restart | The notice names it under `Not brought back`, or one of the cases in [When nothing comes back on its own](#when-nothing-comes-back-on-its-own) applies. | Open Interrupted work (`I`) and the item's details, which say whether the agent can be restored by hand and, if not, why. Restore it (`s`) or use Start over; otherwise see [When an agent is not restored](interrupted-work-restore.md#when-an-agent-is-not-restored). |
| `The deck stopped unexpectedly soon after it last restored agents, so this time it did not bring them back. …` | The daemon stopped unexpectedly while it was bringing agents back, or within five minutes after. | Look at the listed agents before restoring them by hand. If restoring one stops the deck again, leave it listed and report the problem with the [deck log](troubleshooting.md#enabling-debug-logs). |
| `The deck could not read its config file, so it does not bring agents back on its own until the file is fixed. …` | `config.toml` exists but could not be read. | Fix `config.toml`; with the [deck log](troubleshooting.md#enabling-debug-logs) on, the daemon says what in it could not be read. Then restore the listed agents by hand. |
| `The deck could not read its record of earlier restarts, so it does not bring agents back on its own. …` | Part of the deck's record of what earlier starts brought back is unreadable, for example a file in the `auto-restore` folder of the deck's state folder that was edited or damaged. | Restore the listed agents by hand. If it keeps happening, report it with the [deck log](troubleshooting.md#enabling-debug-logs), which names the file. |
| A restored agent does nothing | It is waiting for you, as the restart message asked it to. | Read its pane, then tell it to continue. |
| An agent started working on its own right after the restart | Something the deck does not see gives it a task: a script of yours that adds one, a pipe, or an agent started by its full path. | Stop it if you do not want it to run that task again. To keep it from happening after the next restart, start such agents without it and send the task as a message, or [turn off bringing agents back](#turn-off-bringing-agents-back). |
| `The deck could not check whether a stop is safe, so it stopped nothing. …` when you press **Stop** in the TUI | The daemon did not answer the question the TUI asks first. | Try again, or run `dot-agent-deck daemon stop --force` if you accept that its agents stop. |
| A started-over agent sits at its prompt | The deck started it over without its conversation and sent it nothing, not even a dispatched unit's saved task. | Read its branch, then use [Send saved task](#send-saved-task) or tell it what to do. |
| `The deck is bringing this agent back after its restart.` when you start an agent | The deck is bringing back an agent with the same command in the same folder. | Wait for the notice to say what came back; the agent appears on its own. |
| `daemon stop`, the TUI's **Stop** or **Stop daemon** refuses and names agents | Those agents would start over or not come back after the restart. | Close the ones you are done with, or run `dot-agent-deck daemon stop --force` if you accept that they start over or stay listed. |
| `This agent is already back after the deck restarted.` when the TUI starts | The deck brought the agent back on its own, and the TUI's saved session holds the same agent. | Nothing to do: the agent the deck brought back is the one on your dashboard. |
| `No deck daemon is running.` (exit 3) | Nothing is listening on the deck's socket. | Start the deck, or point `DOT_AGENT_DECK_ATTACH_SOCKET` at the daemon you mean. |
| `The deck could not read its whole work journal, so an item may be missing or out of date.` | Part of the record the list is built from could not be read. | The list shows what could be read. Until a later read succeeds, reclaim and dismiss are refused with `Refused: the deck could not read its whole work journal, …`. Try again later. If the refusal persists, clean up an item's worktree yourself: copy out anything you want to keep, then run `git worktree remove <worktree>` from the repository, and `git branch -D <branch>` only if you no longer need the branch's commits. This does not take the item off the list. To report the problem, include the [deck log](troubleshooting.md#enabling-debug-logs). |
| `The list could not be refreshed, so it may be out of date.`, followed by why | The desktop app or the TUI asked the daemon for the list again and got no answer, so it still shows the last answer. | Close the list and open it again to ask once more. If it keeps failing, check that the daemon is running (`dot-agent-deck daemon status`). |
| `pull request unknown` | The GitHub CLI is not installed or signed in, or did not answer in time. | Check `gh auth status`. Reclaim does not depend on it. |
| `No interrupted item has that id, name or branch.` | Nothing listed matches what you typed, or another client has since dismissed or reclaimed it. | Run `interrupted list` and use the id it prints. |
| `More than one interrupted item matches; use the item's id.` | The name or branch you typed belongs to several items. | Use the item's id. |
| `close <name>` answers `unknown-unit` after a restart | The unit did not come back with the dispatcher that started it, so `close` cannot reach it. | Find the unit in `interrupted list`, and reclaim or dismiss it there. |

## Sections that moved to other pages

These headings moved to other pages; each keeps a pointer here so older links still land.

### What the restored agent is told

Moved to [Restore an Agent](interrupted-work-restore.md#what-the-restored-agent-is-told).

### TUI and desktop app

Moved to [Restore an Agent](interrupted-work-restore.md#tui-and-desktop-app).

### From a shell

Moved to [Restore an Agent](interrupted-work-restore.md#from-a-shell).

### Which agents can be restored

Moved to [Restore an Agent](interrupted-work-restore.md#which-agents-can-be-restored).

### Warned while it runs

Moved to [Restore an Agent](interrupted-work-restore.md#warned-while-it-runs).

### Things to know

Moved to [Restore an Agent](interrupted-work-restore.md#things-to-know).

### When an agent is not restored

Moved to [Restore an Agent](interrupted-work-restore.md#when-an-agent-is-not-restored).
