# Voice Commands

With voice control on in the DOT Deck (`dot-agent-deck`) desktop app, you open and choose agents, daemons, directories and dialogs by saying what you want: name an agent the way you think of it, say the number shown beside an item, or pick from a list when what you said fits several things. Turn voice on with the **Voice off** button at the bottom of the window ([Voice Control](voice.md#turn-on-voice-control)); the TUI has no voice control.

Every phrase below is an example: the app goes by what your sentence means ([How voice understands you](voice.md#how-voice-understands-you)). Typing to an agent is on [Typing and Answering Agents by Voice](voice-typing.md), and hearing agents on [Reading Agents Aloud](voice-reading.md).

## Naming an agent

Say what you know about the agent; its exact name is not needed:

| You can name it by | For example |
| --- | --- |
| Its name or role, as the screen shows it | "open tester", "show me the orchestrator" |
| Its mode | "select dispatcher agent", "go to the dispatcher" |
| Its agent type | "switch to the Codex agent", "open the OpenCode one" |
| Its directory (its own name, not the path) | "open the agent in billing" |
| Its orchestration's title and its role | "open login-fix coder", "show the reviewer in the billing orchestration" |
| The daemon it is on | "open the Codex agent on the local daemon" |
| What it was last asked to do | "show me the one fixing the scroll" |
| When it started | "open the newest agent", "open the oldest one" |
| What it is doing now | "show me the one that's stuck" |

You can combine them ("the newest reviewer"). A name the screen shows wins over a mode of the same name.

- **Agents in an orchestration** are called by the orchestration's title (its group's heading on the dashboard) and their own name, such as "login-fix coder"; the app uses that name in lists, the command palette and [Reading](voice-reading.md#how-agents-are-named). The role alone works while only one agent on screen has it.
- **"Select", "go to" and "switch to"** open an agent when you name one, and switch the daemon shown when you name a daemon ("select the build box daemon").
- **Which daemon's agents.** Voice reaches the agents of the daemon shown, or of every daemon with **All daemons** selected. "open the coder on build box" picks the build box's coder. A daemon that is not connected has no agents to reach.
- **Several fit**, such as "open the Claude agent" with two running: the app [lists them](#when-a-command-matches-several-things). "When it started" needs a daemon that reports start times.
- **Changed under you.** If you switch daemons, or the agent is replaced under the same name, while the app is working out what you said, the command runs nothing and the app says why. Say it again.
- With **Send on-screen names** **Off** in **Settings → Voice**, naming is refused; say the number or click instead.

## Choosing by number

While voice is on, lists you can choose from show a number before each item: the agents on the dashboard, the daemons, directories and modes in the New agent dialog, and the **Daemon** selector's entries while its menu is open.

- **Each list is numbered from 1**, with `..` (the folder above) as directory 1. On the dashboard, every daemon's agents form one list, top to bottom; while it is filtered, only the rows shown are counted. Only what is in front is numbered while a pane, dialog or menu is open.
- **Say the list and the number**: "directory 3", "select directory 13", "daemon 1", "choose mode 2", "open agent 3" ("folder" and "deck" work too). The item is chosen as if clicked.
- **Say the number alone**: "three", "number three", "the third one", "the last one". If several lists show that number, the app asks which one.
- **Bigger numbers** work in words or digits ("twelve", "the twelfth", "one hundred thirty-four"). The dashboard numbers up to 1,000 agents; later ones are opened by name.
- **Press the number key** on a list that shows numbers. A digit typed into a text field is just typed.

Nothing is chosen, and the app says why, when the list changed while you spoke, no item shows that number, or you named the wrong list ("select daemon 13" while 13 is a directory). Mode chips take numbers once a directory is chosen. When a number could also be a name, such as "one" with an agent called `orchestrator-1`, the app asks which you meant. Spoken numbers are worked out on your computer and not sent to the Commands service.

## When a command matches several things

When what you said names more than one thing, the app does not guess: a dialog such as **Which agent?** lists the matches with numbers, a **Cancel** button and a 20-second countdown.

- **Choose** by saying the number ("two", "option two", "the last one") or a listed name on its own, by pressing its number key, or by clicking it. The dialog has the keyboard while open.
- The original command then runs with your choice. A stop or close still opens its confirmation for you to answer by hand.
- **Choose nothing** by saying "cancel", "never mind", "none" or "no", pressing **Cancel** or `Escape`, or clicking outside. It also closes when the countdown ends or voice turns off.
- **Anything else you say** closes the list and runs as a new command. Nothing runs if your answer is not clean (a number not listed, a name matching several), or if what the list was about changed (you moved screen, switched daemon, or the item went away).
- An entry named like a number or "cancel" is chosen with "number one" or a click.

No list is offered while a confirmation is open or when more than nine things match; say the command more specifically.

## Long lists are shown in pages

While voice is on, a list too long for the window is shown a page at a time, so everything is on screen: the directories and modes in the New agent dialog. The dashboard scrolls instead ([Scrolling the dashboard](#scrolling-the-dashboard)).

- **"Page 2 of 3"** shows beside a paged list. Say "next page" or "previous page" to turn it. In the New agent dialog, the directories turn until you choose one, then the modes do.
- **Numbers start at 1 on every page.**
- **Voice works only on the page showing**: naming something on another page tells you where it is (*“docs” is on page 3: say “next page”*). Clicking, the keyboard and **Filter** work as usual.

## Filtering the dashboard

To show only some agents on the [dashboard](dashboard.md#filter-the-dashboard), say which ones:

| You can filter by | For example |
| --- | --- |
| Kind | "show me all orchestration agents", "show only the dispatchers" |
| Status | "show me all working agents", "show only agents waiting for input", "show only busy agents" (every agent whose work is not done) |
| Agent type | "show Codex agents" |
| Daemon | "show the agents on build box" |
| A name or other words | "filter by billing" |

The dashboard opens with that filter set, as if you had chosen it, and the app says what it filtered by. A new filter replaces the old one. Naming one agent ("see only the tester") opens it instead.

**Clearing.** Say "show everything", "clear the filter", "remove the filter" or "reset" from any screen. "Show the dashboard" keeps the filter.

**Needs you only** is separate: say "only the ones that need me" to turn it on ([Needs you only](dashboard.md#show-only-the-agents-that-need-you)). While it is on, "show everything", "show all cards" or "turn off needs you only" turns it off and leaves the filter; then say "clear the filter" to see every agent.

## Filtering directories

While the New agent dialog shows a directory, say "filter" and what to look for ("filter docs", "show only those starting with letter D"). The text goes into the **Filter** box as if typed, and only names containing it are shown. Say "clear filter" to show every directory again.

## Setting the command

Once the New agent dialog has a daemon and a directory, say "set the command to devbox run agent" or "make the command npm run dev". Your words go into **Command** exactly as said, minus a final full stop and surrounding quotes, and the app says what it set. It starts nothing: say "start it" on its own or press **Create agent**. "Use claude" (or another agent) fills in that agent's usual command.

## Scrolling the dashboard

On the dashboard, say "scroll down" or "scroll up" (about one window; "page down", "go up" and "next page" work too), or "scroll to the top" or "scroll to the bottom". Saying the number of a row you have scrolled past opens that agent. With an agent's pane open, the same words scroll the pane instead.

## Scrolling an agent's pane

With an agent's pane open and [typing mode](voice-typing.md#typing-mode) off, "scroll up" and "scroll down" move through what the agent wrote, as `PageUp` and `PageDown` do. "Scroll to the top" and "scroll to the bottom" work in a pane whose history the app shows, such as Claude Code's default interface; agents that keep their own history (Claude Code's full-screen interface, Codex, OpenCode, Pi) scroll a screen at a time only. Scrolling a Devin pane has not been checked. Over a pull request page, the words scroll that page. In the TUI, `PageUp` and `PageDown` do the same ([Scrolling back through a pane](../keyboard-shortcuts.md#scrolling-back-through-a-pane)).

## Pull requests

When an agent has a [pull request badge](dashboard.md#pull-requests), you can open its pull request [inside the app](dashboard.md#read-a-pull-request-in-the-app):

- **On the dashboard:** "open the PR for the coder", "open the coder's PR", "open agent 3's pull request". "Open the PR" alone opens the only agent's, or asks which.
- **In an agent's pane:** "open the PR" opens that agent's; name another agent to open theirs.
- **On the page:** "scroll down", "scroll to the top" and so on scroll it; "open it in the browser" opens your system browser; "close" or "close the PR" closes it. Nothing happens to the pull request on GitHub.

## Generating a config

Say "generate config" (or "update config", or "have the coder write the project config") on the Dashboard or in an agent's pane to open the **Generate .dot-agent-deck.toml** confirmation, as the **Generate config** button does ([Orchestration → Quick setup](../orchestration.md#quick-setup)).

- **On the Dashboard**, name the agent: "generate config with the tester", "generate a config with agent 3".
- **In a pane**, it asks that agent, even with **Send on-screen names** off; ask other agents from the Dashboard. In typing mode, say "typing off" first.

Nothing is sent until you press **Yes**. "Close" answers **No**.

## Approving project commands

While **Review project commands** is open ([Approving Project Commands](../project-trust.md)):

- Say "approve and start" (any request that says *approve*) to press **Approve and start**. "Start it" or "go ahead" approves nothing.
- Say "cancel", "never mind" or "close" to cancel.
- When the review shows **Deny** and **Approve** ([Answering the deck's request](../project-trust.md#answering-the-decks-request)), *approve* presses **Approve** and "cancel" presses **Deny**.
- From a pane or another dialog, say "show the approval" to open a waiting review.

If the review changed around the time you spoke (while you said the words, or while the app worked out what you said), nothing is approved and the app says the review changed; read the review now on screen, then say it again.

## The star reminder

While the [star reminder](index.md#the-star-reminder) is open, say "star the repo" for **Star**, "remind me later" or "not now" for **Later**, and "don't ask again" for **Don't ask again**. "Close" or "cancel" answers **Later**.

## The Antigravity notice

While the [Antigravity notice](../agent-hooks.md#antigravity-cli) is open, say "open issues" or "report a problem" for **Open issues**, and "don't show again" for **Don't show again**. "Close" or "cancel" closes it.

## Checking a daemon's machine

On the dashboard, say "show host", "open host info" or "show resource usage" (or "disk space", "how is the machine doing?") to open a daemon's **Host** figures: free disk space, load and memory ([Check the machine a deck runs on](../session-management.md#check-the-machine-a-deck-runs-on)). With several daemons, name one: "show host for build box". A disconnected daemon has no figures. Say "close" or "close host" to close them. The figures are not read aloud.

## Moving a daemon on the dashboard

On the dashboard, say "move the build box up" or "move the build box down" to move that daemon's section one place, as **Move up** and **Move down** in its **⋯** menu do ([Arrange the daemons](dashboard.md#arrange-the-daemons)). Name the daemon each time; "move up" on its own asks which. The new order is kept.

## Checking the counters

On the dashboard, say "show the counters", "show the stats" or "how many agents are running?" to open the counters list ([Check what is running](dashboard.md#check-what-is-running)). Say "close" to close it. The counts are not read aloud.

## Interrupted work

When a daemon restart left work behind ([Interrupted Work](../interrupted-work.md)), say "show interrupted work" or "what did the restart leave behind?" to open that daemon's **Interrupted work** dialog; with several such daemons, name one ("show interrupted work on build box"). In the dialog:

- "reclaim the second one" or "reclaim fix-login" says what reclaiming would do; it happens when you confirm on screen;
- "dismiss the first one" or "dismiss all" asks you to confirm on screen;
- "show the details of the first one", "show its reports", "next reports" and "previous reports" show them on screen;
- "restore the agent" or "bring back fix-login" opens the [restore](../interrupted-work-restore.md) question, which you answer on screen.

Name an item by position ("the last one"), name or branch; otherwise the selected row is used.

What you say acts on the dialog as it was on screen while you said it. If the dialog changed around the time you spoke (another daemon's dialog opened, or the list or the selected row changed), nothing runs and the app says the list changed; look at the list, then say it again. What your own spoken command changes, such as the question it asks or the list it shows again, does not count against what you say next, once that change is on screen.

**Send saved task.** When a restart started an agent over without its saved task ([What comes back on its own](../interrupted-work.md#what-comes-back-on-its-own)), say "send saved task" on the dashboard, or "send fix-login its saved task" when several are waiting.

## Agents in Substrate

Say "save the agent's work" on the dashboard to bring the work of an agent that runs in [Agent Substrate](../substrate-work.md) into your repository now, or name the agent ("save fix-login's work") when several are on screen. Its row then says `Work saved just now`.

Say "set up Substrate" to open the [step-by-step guide](../substrate.md#set-up-a-deck-step-by-step) for the deck **New agent** or **Settings → Substrate** shows, or for the selected deck when neither is open. While the guide is open, say "choose Substrate" or "this machine" to go to its **Where agents run** step and choose there. Say "sign Claude Code in with my subscription" or "use the API key for Claude Code" to choose how Claude Code signs in, in the open guide or for the selected deck. Say "run new agents in Substrate by default" or "start agents locally by default" on the dashboard to change where **New agent** starts the deck's agents.

## When a voice command does not work

Setup and recognition problems are in [Voice Control → When it does not work](voice.md#when-it-does-not-work).

| What you see | What to do |
| --- | --- |
| A command runs nothing and says the agent, daemon, screen or list changed | Say it again. |
| A spoken number chooses nothing because the numbers changed | Look at the new numbers and say it again. |
| "no daemon matches …" | Say the daemon's name as the **Daemon** selector shows it, or its number. |
| "Select daemon 13" says no daemon shows 13 | Name the list the number is on, such as "directory 13". |
| "is on page 2: say “next page”" | Turn the page, or narrow a directory list with "filter …". |

## Sections that moved to other pages

### Retrying or cancelling a deck message

Voice no longer retries or cancels a deck message, and the desktop app has no buttons for it: do it from the TUI, as [Retry or cancel a message](../orchestration-delivery.md#retry-or-cancel-a-message) describes.
