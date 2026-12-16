# Dashboard

The **Agent dashboard** is the main screen of the desktop app of DOT Deck (`dot-agent-deck`) and the one it opens on: every agent on the daemons you are watching, one row each. Click a row to open that agent's terminal, or press **New agent** to start one.

It is the desktop counterpart of the TUI's dashboard, which shows the same agents as cards ([Session Management](../session-management.md)). The Dashboard can also show each agent as a card ([Agent Cards](agent-cards.md)) and, with the experimental flag on, your dispatcher's picture of its work ([Fleet View](../fleet-view.md)).

## Check what is running

1. Choose what to watch with the **Daemon** selector under the title: **All daemons**, **This machine** (the default), or one remote daemon. To add a deck on another machine, press **Add a deck** at the bottom of the Dashboard, or choose **Add a deck…** at the bottom of the selector ([Daemons → Add a deck on another machine](daemons.md#add-a-deck-on-another-machine)).
2. Read the counters button beside **New agent**, for example `7 agents`. It adds a count only when something needs you: amber `1 needs input`, red `1 error`, and red `2/4 daemons` when some daemons have not answered. Hover or click it to see every count: **AGENTS**, **WORKING**, **THINKING**, **COMPACTING**, **NEEDS INPUT**, **ERROR**, **WAITING**, **IDLE**, **GROUPS**, and **DAEMONS** as `<answered>/<shown>`. With voice on, "show the counters" opens it ([Voice Control → Checking the counters](voice-commands.md#checking-the-counters)). The TUI's dashboard shows the same counts on one line.
3. Read the rows, one section per daemon. **Refresh** reconnects to the daemons and rereads their agent lists. The **⋯** button right of **Refresh** holds [Needs you only](#show-only-the-agents-that-need-you); with agent cards on, a number on it says how many agents need you. Scroll with the mouse, the keyboard or [by voice](voice-commands.md#scrolling-the-dashboard).

## One section per daemon

Each daemon's section is headed with its name (**Local daemon** for this machine, the ssh user and host for a remote one) and has:

- **Stop daemon** ([Daemons → Stop a daemon](daemons.md#stop-a-daemon)), **New agent**, which starts an agent on that daemon, and, for a remote daemon older than the app, **Upgrade** ([Daemons → Upgrade a remote daemon](daemons.md#upgrade-a-remote-daemon)).
- A **⋯** menu, with **Move up** and **Move down** while more than one daemon is shown ([Arrange the daemons](#arrange-the-daemons)) and, while the daemon shows agent cards, **Card actions**, which opens [the Card actions editor](agent-cards-catalog.md#the-card-actions-editor).
- A **Host** button: green when the machine's disk, load and memory are fine, amber **Host: warning** or red **Host: critical** when one is not. Click it, or `Tab` to it and press `Enter`, to open **Host of this deck** with each figure; `Esc` closes it. With voice on, say "show host" ([Voice Control → Checking a daemon's machine](voice-commands.md#checking-a-daemons-machine)). The TUI shows the same figures with `m` ([Session Management → Check the machine a deck runs on](../session-management.md#check-the-machine-a-deck-runs-on)).

### Arrange the daemons

With more than one daemon on the Dashboard, put them in the order you want: drag a daemon by the handle at the left of its name (⋮⋮) and drop it on the upper or lower half of another daemon's section, choose **Move up** or **Move down** in its **⋯** menu, or `Tab` to its handle and press `↑` or `↓`. With voice on, say "move the build box up" ([Voice Control → Moving a daemon on the dashboard](voice-commands.md#moving-a-daemon-on-the-dashboard)).

The order is kept by the app on this computer and survives a restart. A daemon you add appears at the bottom. A daemon reconnecting, restarting or answering before the others, a **Refresh**, or adding or removing another daemon does not move the rest. A daemon you remove and later add back at the same address returns to the place it had. The TUI shows one daemon at a time, so it has no daemon order.

### Agents in a section

Inside a section, agents are grouped: **Standalone agents** (kicker **NO TAB**) and one group per orchestration (kicker **ORCHESTRATION**), whose rows are in role order with the start role marked **ORCHESTRATOR**. A group header shows how many agents it holds, how many are in each status, and the working directory most of them share; a row shows its own directory only when it differs.

## Rows and columns

A row shows **Status**, **Agent**, **Uptime** and **Working directory** by default. **Columns** adds or removes any of these, and **Restore defaults** goes back to the four. The choice is kept by the app on this computer, not in the [settings file](settings.md#the-settings-file). The TUI has no column choice.

| Column | What it shows |
| --- | --- |
| **Status** | The agent's [status](#statuses), with its colour mark. |
| **Agent** | Its name and orchestration role, then its badges: **ORCHESTRATOR**, the pull request, and an amber **Needs you** when its card needs you (hover it to see why). It cannot be removed. |
| **Last activity** | How long ago the daemon last saw the agent do anything. |
| **Uptime** | How long the agent's current process has been running. |
| **CLI** | The program the agent runs (`claude`, `codex`, …). |
| **Active tool** | The tool running now and a short form of its argument, or `no active tool`. |
| **Tools** | How many tool calls the agent has reported. |
| **Working directory** | Where the agent runs. |
| **Last prompt** | The last prompt sent to the agent. |

At the right end of each row are **Close** (`Close <name> agent`) and, with agent cards, a **⋯** menu.

## Filter the dashboard

1. Type into **Filter agents** to show only agents whose name, role, orchestration, working directory or last prompt contains the text (case does not matter).
2. Press **Filter** to tick entries in four lists: **Kind** (orchestration roles, single agents, dispatchers or schedule agents), **Status**, **Agent type** and **Daemon**.

An agent shows when it matches the text and one ticked entry in each list you used: ticking **Working** and **Thinking** under Status and **Codex** under Agent type shows the Codex agents that are working or thinking. Dispatchers and schedule agents are the ones started with those modes of [New agent](new-agent.md).

While a filter is set, a line under the header says what you see, such as `Showing 4 of 11 agents · Working · Dispatchers`, with a remove control per part and **Show all** to clear it. The counters still count the whole fleet. A daemon or group with no matching agents shows one line, such as `build-box: no matching agents`. The filter lasts until you clear it or quit the app; you can also set it [by voice](voice-commands.md#filtering-the-dashboard). The TUI's dashboard has no filter.

## Show only the agents that need you

While the daemons show [agent cards](agent-cards.md), open the **⋯** menu right of **Refresh** and choose **Needs you only**:

- In the Table view, only the agents that need you show, with the agents they sit under (the orchestrator or the dispatcher that started them).
- In the Cards view, the cards that neither need you nor lead to one fade ([Agent Cards → Needs you only](agent-cards.md#needs-you-only)).

A **Needs you only ×** chip beside **Filter** turns it off. It combines with [the filter](#filter-the-dashboard). A daemon from a release without agent cards marks nobody as needing you. When no card needs you, a line says "Nothing needs you right now.", or "No card needs you." naming each daemon it cannot speak for (one without cards, or one not answering). With voice on, say "only the ones that need me" or "show all cards". The TUI has no Needs you only.

## Statuses

The app uses the TUI's words for statuses, on the table, the cards and the counters ([Session Management → Session Statuses](../session-management.md#session-statuses)):

| Status | Meaning |
| --- | --- |
| **THINKING**, **WORKING**, **COMPACTING** | Busy: reasoning, running a tool, or compacting its conversation. |
| **NEEDS INPUT** | Waiting for you. Answer in its pane, or from the app or by voice when the deck knows the question; its row then shows `QUESTION` and how long it has waited, and the app sends a notification once it has waited 10 minutes ([When a question waits](../session-management.md#when-a-question-waits)). |
| **WAITING** | Its turn ended while a command or subagent it started is still running (a hollow mark). It turns **IDLE** when they end ([Work left running after a turn](../session-management.md#work-left-running-after-a-turn)). |
| **IDLE** | Finished its turn and waiting for a prompt. |
| **ERROR** | Something went wrong, including a message the deck could not deliver. Read the notice and open the pane. |
| **BLOCKED** | The provider refused it: a usage limit or credit pool is exhausted. The pane says which limit. |
| **RUNNING** | No status reported yet, such as a plain shell or an agent without hooks ([Troubleshooting → Hooks](../troubleshooting-agents.md#hooks)). |

## Message delivery and handoffs

Agent tiles show `✉N queued` while messages await acknowledgement and `✉ delivered` once received. A failed delivery turns the tile to **error** with `not delivered: …`. When the deck cannot tell whether a message arrived (`✉ delivery uncertain`, or `✉ may not have reached the agent` for Pi), the tile lists each message with **Retry** and **Cancel**. The handoff rail tracks worker handoffs as `delegated · queued`, `delivered · working`, `work-done` and `not delivered`; a delivered message is a receipt, so read the worker's report before treating its work as done. The TUI's cards show the same states (`i` lists the messages); it has no handoff rail. [Delivery in the desktop app and the TUI](../orchestration-delivery.md#delivery-in-the-desktop-app-and-the-tui) covers the rest.

## The agent pane

1. Click an agent's row (or `Tab` to it and press `Enter`), or its card in the Cards view. Its live terminal opens over the Dashboard, on the **Terminal** tab. Opening it clears the **Needs you** its card raised for a waiting or failed report.
2. Type a prompt: the pane opens with the keyboard in the terminal, unless the terminal is read-only or the pane opens on its **Card** tab. [Keys typed into an agent's terminal](settings.md#keys-typed-into-an-agents-terminal) says which keys reach the agent.
3. Scroll up to read earlier output; a scrollbar shows how far back you are.
4. To copy, drag across the output. Agents that handle the mouse themselves (Codex, OpenCode, Claude Code in fullscreen mode) copy when you release the button. Otherwise press your system's copy key: `⌘C` on macOS, `Ctrl+Shift+C` on Linux, `Ctrl+C` or `Ctrl+Shift+C` on Windows. Plain `Ctrl+C` interrupts the agent, except on Windows while text is highlighted: there it copies and clears the highlight, so pressing it again interrupts.
5. Press **Back to dashboard**, the **×** in the header, or `Escape` when not typing in the terminal. While you type, `Escape` goes to the agent: press `Ctrl+D` first to move the keyboard out of the terminal, as in the TUI, and `Ctrl+D` again to type. The agent keeps running.

The header names the agent (`prd-1401 / coder` for an orchestration role), its command in muted text, its status and badges. Rename an agent in the TUI (`r`); the Dashboard has no rename. Below it, a line such as `Background: 2 commands, 1 subagent · 3h 12m` shows work left running after a turn, and **TIME** and **TOOLS** show how long the agent has run and how many tool calls it made.

When the agent has a card, a **Card** tab beside **Terminal** shows its report, questions and actions ([The Card tab](agent-cards.md#the-card-tab)), with a bell while it needs you. **Previous agent**, **Next agent** and **Next needing you** in the header (`[`, `]` and `n` when not typing; press `Ctrl+D` first while typing) move between agents. Moving this way leaves the keyboard where it was; press `Ctrl+D` or click the terminal to type. **Generate config** asks the agent to write `.dot-agent-deck.toml` ([Generate a config with an agent](#generate-a-config-with-an-agent)). The red **Close agent** button ends the agent ([Closing agents and orchestrations](#closing-agents-and-orchestrations)); with voice on and typing mode off, "stop" or "close this agent" opens the confirmation ([Voice Control](voice-typing.md#interrupt-clear-and-scratch-that)).

In the TUI, a mouse drag copies on release and `v` in command mode opens copy mode ([Keyboard Shortcuts → Copying text](../keyboard-shortcuts.md#copying-text)); over ssh the copy depends on your terminal ([Troubleshooting → Copy and paste](../troubleshooting.md#copy-and-paste)). In either client, agents such as Codex and Pi copy to the clipboard of the machine they run on, so with a remote daemon the copy may land there.

What can go wrong in the pane:

- **"No terminal here: the desktop has no live connection to <daemon>…"**: the daemon stopped answering. The terminal comes back when it answers again.
- **"Terminal input unavailable: this agent has no live terminal, only its history"** (or without `, only its history`): the terminal is read-only. The TUI shows the same words in its status line.
- **"[agent-deck] Input not delivered: <why>"** in the terminal: the daemon turned down what you typed, for example because `the agent has exited`. The TUI shows `Input not delivered: <why>` and goes back to command mode.

## Pull requests

When an agent works on a branch with a GitHub pull request, a badge shows on its row and in its pane's header: GitHub's icon for the state (open, draft, merged or closed), the number, the CI result (green check, red cross, amber dot while running) and the review (approved, changes requested or review required) in a filled circle. Hover it for the details, such as `Pull request #1234: open, review required; CI: 1 failing, 24 passing`. The CI result is GitHub's overall one, so a failing check that is not required still shows the red cross.

The badge appears by itself when the agent's working directory is a git repository with a GitHub `origin`, on a branch other than the default one, and that branch has a pull request. It updates within about a minute. If it is missing, see [Troubleshooting → An agent has a pull request but no badge](../troubleshooting.md#an-agent-has-a-pull-request-but-no-badge).

### Read a pull request in the app

1. Click the badge, or with voice on say "open the PR for the coder" ([Voice Control → Pull requests](voice-commands.md#pull-requests)). GitHub's page opens inside the app.
2. Read, comment and review as on github.com.
3. The toolbar has **Back**, **Open in browser** (opens the page in your system browser and closes it in the app) and ✕.
4. `Escape` closes the page, after closing whatever GitHub menu or field has it first.

Links to other sites open in your system browser.

### Signing in to GitHub in the app

The page has its own GitHub sign-in, separate from your browser's, and the app remembers it. Sign-ins that leave GitHub (SAML single sign-on, Google or Apple) open in your system browser instead: use **Open in browser** to work on the pull request there. To sign out, use [Settings → GitHub](settings.md#github).

### In the TUI

The TUI shows the badge on the card's bottom border as glyphs, for example `#1234 ⊙ ✓ ◉` ([Session Management → Pull request badge](../session-management.md#pull-request-badge)), and `o` opens the selected card's pull request in your system browser. The desktop app has no `o` key.

## Generate a config with an agent

Open the agent's pane and press **Generate config**, or with voice on say "generate config with" and the agent's name. The dialog asks whether to have the agent analyse the project and create `.dot-agent-deck.toml`: **Yes** sends the request (the pane shows `Config request sent to the agent's inbox.`), **No** sends nothing. The agent proposes a config and writes it once you approve. When the project already has one, the button reads **Update config** and the agent proposes changes to the existing file. If the request cannot be sent, the app says why, such as `This daemon is too old to generate a config. Upgrade the daemon to use Generate config.` In the TUI, select the card in command mode and press `g`. [Orchestration → Quick setup](../orchestration.md#quick-setup) has the rest.

## Closing agents and orchestrations

- **Stop one agent:** press **Close** on its row, or **Close agent** in its pane, then **Close agent** in the `Close <name>?` confirmation, which names the daemon.
- **Stop every role of an orchestration:** press **Close** on its group header and confirm **Close all N roles**. A role's own confirmation offers **Close agent** (that role only) and **Close orchestration** (every role); on the orchestrator, **Close orchestration** is highlighted.
- **Keep the worktree:** for a dispatched unit, tick **Keep the worktree** before closing, and the unit's worktree stays on disk so you can start another agent in it. A notice `Worktree kept on request:` names the directory. After an upgrade, restart the daemon to get the checkbox.

**Check it worked:** the row or group disappears. If the app cannot confirm that some roles stopped, it says how many may still run on which daemon; open the TUI against that daemon, or run `dot-agent-deck daemon status` on its host, to see what is still there.

If a dispatched unit has uncommitted changes or worktrees inside its worktree, the confirmation warns that the worktree will be **KEPT**, and a notice names the directory kept; a clean one is removed. See [Dispatcher Mode → Finish up](../dispatcher-mode.md#finish-up).

In the TUI, press `Ctrl+W` on a card or close an orchestration's tab; it offers **Close, keep worktree** for a dispatched unit. The TUI has no single-role close: closing a role closes its whole orchestration.

## When a daemon is not there

A daemon section shows one of these instead of its agents:

| Title | What it means | What to do |
| --- | --- | --- |
| **Daemon disconnected** | The app is not connected; the sentence under it says why. | Press **Start daemon** or **Reconnect** ([Daemons → Start a daemon from the app](daemons.md#start-a-daemon-from-the-app)). |
| **Waiting for this daemon** | The app is still connecting. | Nothing. If it never answers, press [Test connection](daemons.md#test-connection) in **Settings → Daemons**. |
| **Establishing control channel** | The app is reading the agent list. | Nothing. |
| **Daemon not configured** | A remote daemon has no socket path yet. | Press **Test connection** for it in **Settings → Daemons** while its daemon is running; it finds the path and saves it. |
| **Incompatible daemon** | The daemon and the app are different versions; the message says which is older. | Update the older one ([Installation → Keep the app and the daemon on the same release](../installation.md#keep-the-app-and-the-daemon-on-the-same-release)) with the note's buttons, below. |
| **Desktop bridge error** | The app could not read the daemon's agents. | Press **Reconnect**; if it keeps happening, restart the app. |
| **No agents are running yet** | The daemon runs no agents, as on a fresh install. | Press **New agent**. To add a deck on another machine, press **Add a deck** below the daemons ([Daemons](daemons.md#add-a-deck-on-another-machine)). |

### The Incompatible daemon note

- **Upgrade** (a remote daemon older than the app) installs the app's version there and restarts the daemon, asking before it stops an agent ([Daemons → Upgrade a remote daemon](daemons.md#upgrade-a-remote-daemon)).
- **Replace daemon** (this machine) starts the daemon that came with the app, asking before it stops an agent.
- **Connect anyway**, only when the app could misread the daemon, uses it until you quit the app, along with any other daemon refused for the same reason; some of what it shows may be wrong.
- **Reconnect** tries again.

### When a daemon restarts

The app removes the restarted daemon's old tiles and panes; the daemon brings back the agents it can as new rows under the same names. A notice says what came back, such as `The deck restarted. Back with their conversations, waiting for you: coder. Started over without their conversations: reviewer.`, or names the agents that were stopped, and stays until you close it. A dispatched unit that started over shows **Send saved task**. When work was left behind, the section shows a banner such as `3 interrupted items from before the restart` with **Show**, which opens the **Interrupted work** dialog ([Interrupted Work](../interrupted-work.md)). The TUI shows the same notice above its footer.
