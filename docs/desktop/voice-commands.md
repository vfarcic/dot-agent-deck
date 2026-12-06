# Voice Commands

With voice control on in the DOT Deck (`dot-agent-deck`) desktop app, you open and choose agents, daemons, directories and dialogs by saying what you want: name an agent the way you think of it, say the number shown beside an item, or pick from a list when what you said fits several things. Turn voice on with the **Voice off** button at the bottom of the window ([Voice Control](voice.md#turn-on-voice-control)); the TUI has no voice control.

This page covers addressing things by voice and the commands for each screen and dialog. Typing to an agent and answering its questions are on [Typing and Answering Agents by Voice](voice-typing.md), and hearing agents' turns on [Reading Agents Aloud](voice-reading.md). Every phrase below is an example: the app goes by what your sentence means ([How voice understands you](voice.md#how-voice-understands-you)), except where a section says only the listed words work.

## Naming an agent

You do not have to say an agent's exact name. Say what you know about it:

| You can name it by | For example |
| --- | --- |
| Its name or role, as the screen shows it | "open tester", "show me the orchestrator" |
| Its mode | "select dispatcher agent", "go to the dispatcher" |
| Its agent type | "switch to the Codex agent", "open the OpenCode one" |
| Its directory | "open the agent in billing" |
| Its orchestration's title and its role | "open prd-1401 coder", "show the reviewer in the PRD 1487 orchestration" |
| The daemon it is on | "open the Codex agent on the local daemon" |
| What it was last asked to do | "show me the one fixing the scroll" |
| When it started | "open the newest agent", "open the oldest one" |
| What it is doing now | "show me the one that's stuck" |

You can combine them, as in "the newest reviewer". A name the screen shows wins: "open tester" opens the agent called tester even if another agent runs in a mode called tester. A directory is named by its own name, not its full path.

**Agents in an orchestration** are called by the orchestration's title (the heading its group has on the dashboard) followed by their own name, for example "prd-1401 coder". The app uses that name when it lists agents for you to choose from, in the command palette's **Focus** entries, when it tells you an agent is on another page, when it tells you about a question the agent is waiting on, and when [Reading](voice-reading.md#how-agents-are-named) speaks. Every run of an orchestration has the same roles, so say the title when several orchestrations are running. The role alone works while only one agent on the screen has it; when several do, the app asks which one you meant. An agent that is not part of an orchestration is called by its own name.

"Select", "go to" and "switch to" open an agent when you name an agent. When you name a daemon, as in "select the build box daemon", they switch which daemon the app shows instead.

If what you said fits more than one agent, for example "open the Claude agent" with two Claude Code agents running, the app lists them for you to choose from ([When a command matches several things](#when-a-command-matches-several-things)). "When it started" needs a daemon that reports when each agent started; if one of the agents you meant has no start time, the app lists them instead of guessing.

**Which daemon's agents.** Voice reaches the agents of the daemon the app shows; with **All daemons** selected, the agents on every daemon the dashboard shows. Naming a daemon picks among its agents: "open the coder on build box" opens the build box's coder, even when this machine has a coder too. When what you said fits agents on more than one daemon, the list names each one's daemon, such as "coder on build box". A daemon that is not connected has no agents to reach.

**Changed under you.** A command that names an agent, such as "stop the planner" or "close the review orchestration", runs nothing, and the app says why, if you switch daemons or that agent is replaced by a new one under the same name while the app is still working out what you said. Say it again to act on the agent that is there now. Telling a replacement apart needs a daemon that reports when each agent started.

With **Send on-screen names** set to **Off** in **Settings → Voice**, the app cannot pick an agent, daemon, directory, mode or orchestration from what you say: such a command is refused with the reason. Say its number ([Choosing by number](#choosing-by-number)) or click it instead.

## Choosing by number

While voice is on, the lists you can choose from by voice show a number before each item: the agents on the dashboard, the agent tiles on the Daemons screen, the daemons, directories and modes in the New agent dialog, and the entries of the **Daemon** selector while its menu is open, **All daemons** included. With voice off, they look as they always do.

- **Each list is numbered from 1.** When several lists are visible together, as in the New agent dialog, each has its own numbers: the daemons 1, 2…, the directories 1, 2… (with `..` for the folder above as 1), and the modes 1, 2….
- **On the dashboard** the agents of every daemon are one list, numbered top to bottom, and a number stays with its row wherever the dashboard is scrolled. While the dashboard is filtered, only the rows it shows are counted, so "one" opens the first row on screen.
- **Only what is in front is numbered** while an agent's pane, the New agent dialog or the **Daemon** menu is open. A list shown in pages is numbered from 1 on every page ([Long lists are shown in pages](#long-lists-are-shown-in-pages)).

How to choose:

- **Say the list and the number**: "directory 3", "select directory 13", "daemon 1", "choose mode 2", "agent 3" or "open agent 3". "Folder" works for directory, "deck" for daemon, and you can start with "select", "choose", "pick", "open", "enter", "go to" or "switch to". The item is chosen as if you had clicked it: an agent opens, a daemon or mode is chosen, a directory opens (`..` goes up).
- **Say the number on its own**: "three", "3", "number three", "the third one" or "the last one". When only one list on screen shows that number, its item is chosen straight away. When several do, for example directory 3 and mode 3, the app asks which one you meant, listing them as "Directory 3: scratch" and "Mode 3: Review".
- **Numbers above nine** work the same way, in words or digits: "twelve", "number twenty-three", "the twelfth", "23", and past ninety-nine "one hundred thirty-four", "a hundred and five", "the hundredth" or "134". The dashboard numbers up to 1,000 agents; agents after the thousandth have no number and are opened by name.
- **Press the number key**, such as `3`, on a list that shows numbers. It chooses from the list you are in: with the directories selected, `3` opens directory 3; with a mode selected, `3` chooses mode 3. On the Daemons screen the `1`–`4` keys select the tile with that number. A digit typed into a text field, such as the directory **Filter**, **Name** or **Command**, is just typed.

When a number chooses nothing:

- **The list changed while you spoke**, for example a directory opened, you filtered it or an agent finished: the numbers change straight away, so nothing is chosen and the app says so, because the number may now belong to another item. Say it again.
- **No item shows that number**: nothing is chosen, and the app says so.
- **You named the wrong list**: "select daemon 13" while only a directory shows 13 leaves everything as it is, and the app tells you that 13 is a directory. The Mode chips can be chosen by number once a directory is chosen; until then a number names only a daemon or a directory.
- **The number could also be a name**, for example "one" with an agent called `orchestrator-1`, or "folder 13" with a directory called `folder-13` that shows another number: the app asks which one you meant ([When a command matches several things](#when-a-command-matches-several-things)). "Directory 13" always means the directory showing 13.

A spoken number, with or without its list, is worked out on your computer and is not sent to the Commands service. Anything else, such as "open number three", is a command like any other.

## When a command matches several things

If what you said names more than one thing on screen, for example "open the agent" with several agents on the dashboard, the app does not guess. A dialog opens in the middle of the screen, over whatever is there (an agent's pane or the New agent dialog included), asking which one you meant, for example **Which agent?**. It lists the matches as a numbered list, with a **Cancel** button and a countdown. The row at the bottom keeps showing what the app heard.

To choose:

- **Say the number**: "two", "2", "number two", "option two", "the second one" or "the last one", on its own.
- **Say the name** of one of the listed entries on its own, such as "Desktop implementation". A sentence that only contains a listed name, such as "stop Planner", is not an answer: the list closes and that sentence runs as a new command.
- **Press its number** on the keyboard, such as `2`. A number that is not on the list does nothing.
- **Click** an entry, or reach it with `Tab` and press `Enter`.

The dialog takes the keyboard while it is open, starting on the first entry, so the keys you press go to it rather than to an agent's terminal; when it closes, the keyboard goes back to where it was. The command you first gave then runs with the entry you chose, without sending what you said to the Commands service again. Choosing does not skip a confirmation: if the command stops an agent or closes an orchestration, the confirmation still opens, and you answer it by hand.

To choose nothing, say "cancel", "cancel that", "never mind", "none", "none of them", "neither" or "no" on its own, press **Cancel**, press `Escape`, or click outside the dialog. `Escape` closes only the dialog: a pane or the New agent dialog behind it stays open. The dialog also closes on its own when its countdown reaches zero after 20 seconds, and when you turn voice off; nothing runs.

The list closes without choosing when:

- **You say something else**: it is treated as a new command.
- **What you said is not a clean answer**: a number that is not on the list, a name that matches more than one entry, or on its own the name of something on screen that is not on the list. Nothing runs; say the command again, more specifically.
- **An entry's name is itself a number or a way of cancelling**, for example an agent called "two" or "cancel": saying just that name chooses nothing and the app says why. Say the command again, then "number" and the entry's position, such as "number one", or click the entry.
- **What the list was about changed after it appeared**: you moved to another screen, the New agent dialog opened, closed or changed, the directory it showed moved, a daemon's address changed, the agent, daemon or orchestration you chose is no longer there, you switched daemons, or the agent you chose was replaced by a new one under the same name after you gave the command. Nothing runs, and the app says why.

A list is not offered while a confirmation is open, or when more than nine things match; the app then says what matched, and you say the command again, more specifically. Some refusals are never turned into a list, for example "switch to build, not staging", where choosing between the two would let you pick the daemon you just ruled out.

## Long lists are shown in pages

While voice is on, a list that does not fit in the window is shown a page at a time instead of scrolling, so everything you can choose by voice is on screen. This applies to the directories and the modes in the New agent dialog and the agent tiles on the Daemons screen. A list that fits is shown whole, and with voice off every list scrolls as usual. The dashboard is not split into pages; it scrolls ([Scrolling the dashboard](#scrolling-the-dashboard)). The daemons in the New agent dialog are not split into pages: every daemon that can take a new agent is shown in full.

- **Each page fills the space the list has.** Directories and modes are laid out in as many columns as fit, and a short list uses only the columns it needs, so a few long directory names are shown whole. A name that is cut short shows in full when you hover over it. The Daemons screen shows four tiles per page, the four the `1`–`4` keys select.
- **"Page 2 of 3"** shows beside a list that has pages: next to the **Directory** heading or under **Mode** in the New agent dialog, and above the tiles on the Daemons screen.
- **Say "next page" or "previous page"** to turn it ("go to the next page" and "go back a page" work too). On the last page, the first page, or a screen with no pages, nothing moves and the app says why. In the New agent dialog, the directories turn until you choose one, and then the modes do.
- **Numbers start at 1 on every page** and refer to the page showing. A number you began to say before the page turned chooses nothing, and the app asks you to say it again.
- **Voice works only on the page showing.** Naming something on another page, such as "open docs", chooses nothing; the app tells you where it is, for example *“docs” is on page 3: say “next page”*. Clicking, the keyboard and the **Filter** box work as usual: moving the selection with the arrow keys or `j` and `k` turns to the page it lands on.

## Filtering the dashboard

To show only some agents on the [dashboard](dashboard.md#filter-the-dashboard), say which ones, from the dashboard or the Daemons screen:

| You can filter by | For example |
| --- | --- |
| Kind | "show me all orchestration agents", "show only the dispatchers" |
| Status | "show me all working agents", "show only agents waiting for input", "show only the agents that are waiting", "show only busy agents" (Working, Thinking and Waiting: every agent whose work is not done) |
| Agent type | "show Codex agents" |
| Daemon | "show the agents on build box" |
| A name or other words | "filter by billing" |

The app opens the dashboard with that filter set, exactly as if you had chosen it in the dashboard's filter, and says what it filtered by, for example *Filtering the agent dashboard. Status: Working.* A new filter replaces the one before it. A part the app did not catch is left out, and the app says so; when it catches none, the filter is left as it was. Naming one agent still opens that agent: "open tester" and "see only the tester" open the tester's pane rather than filtering.

**Clearing the filter.** Say "show everything", "show all agents", "clear the filter", "remove the filter" or "reset", from any screen: the filter is cleared and the dashboard is shown, opening it if you were somewhere else. With no filter set, "show everything" just opens the dashboard. "Show the dashboard" opens the dashboard and keeps the filter as it is.

**Needs you only is separate from the filter.** [Needs you only](dashboard.md#show-only-the-agents-that-need-you) narrows the Table view to the agents that need you, and in the Cards view fades the cards that neither need you nor lead to one, whatever the filter is. Clearing the filter leaves it on, and turning it off leaves the filter as it is. Say "only the ones that need me" to turn it on. While it is on and you are on the dashboard, "show everything", "show all", "show all cards" and "show every agent" turn **Needs you only** off and leave the filter as it is, and "clear the filter" is not always understood there: the app may say it cannot do it. While it is off, "show all cards" on the Table view switches to the Cards view. To see every agent again while **Needs you only** is on, do both:

1. Turn **Needs you only** off: press the **Needs you only ×** chip beside **Filter**, or, on the dashboard, say "turn off needs you only" or "show all cards".
2. Clear the filter if one is set: press **Show all** on the line under the header, or say "clear the filter".

## Filtering directories

While the New agent dialog shows a directory, say "filter" followed by what to look for, such as "filter docs" or "filter by api". The app puts that text in the **Filter** box, exactly as if you had typed it, and the list shows only the directories whose names contain it, in upper or lower case. Longer requests work too: "show only those starting with letter D" sets the filter to `d`, which, as when you type it, also keeps names that have a `d` anywhere else. The app says what it applied, for example *Filtering by “d”.* It uses only words you said: if what you asked for is not in your words, the filter is left as it was and the app says so. Say "clear filter" to empty the box and show every directory again.

## Setting the command

Once the New agent dialog has a daemon and a directory chosen, say "set the command to" followed by the command, such as "set the command to devbox run agent" or "make the command npm run dev". The app puts exactly the words you said in the **Command** field, as if you had typed them, and says what it set, for example *Command: “devbox run agent”.*

- **Word for word.** Only the full stop at the end of your sentence and any quotes around the command are left out, so "set the command to ./run.sh" sets `./run.sh`, not `run.sh`. If what would go in the field is not what you said, the field is left as it was and the app says so. A command containing an invisible character, such as a direction override or a zero-width space, is refused.
- **It starts nothing**, even when the command contains words like "run", and a sentence that mentions the command does not start the agent, such as "set the command to bash and start it": check the form, then say "start it" on its own or press **Create agent**.
- Saying "use claude" (or another agent) fills in that agent's usual command instead.

## Scrolling the dashboard

The dashboard looks the same with voice on as with voice off: nothing is left out, and when it is taller than the window, it scrolls, with a scrollbar on the right edge. Voice only adds the numbers. Scroll with the mouse, the trackpad or the keyboard as usual, or by voice:

- **"scroll down"** or **"scroll up"** moves the dashboard about one window. "Scroll down a bit", "go down", "page down", "go up", "page up", "next page" and "previous page" work too.
- **"scroll to the top"** or **"scroll to the bottom"** goes to the first or the last daemon.
- When the dashboard is already at the top or the bottom, or fits the window, nothing moves and the app says so.
- **Saying the number of a row you have scrolled past**, such as "open agent 12" or "twelve", opens that agent as usual and scrolls its row back into view behind the pane, so it is in front of you when you close the pane.

Scrolling the dashboard by voice works on the dashboard itself, not while the New agent dialog is open over it. With an agent's pane open, the same words scroll the pane instead ([Scrolling an agent's pane](#scrolling-an-agents-pane)).

## Scrolling an agent's pane

With an agent's pane open and [typing mode](voice-typing.md#typing-mode) off, **"scroll up"** and **"scroll down"** move back and forward through what the agent wrote, about a screen at a time, including while the agent is still working. They do what `PageUp` and `PageDown` do when you press them in the pane:

- **Claude Code with its full-screen interface, Codex, OpenCode and Pi** keep their own history, and the agent scrolls it.
- **Claude Code with its default interface** writes its output into the pane's history, and the words scroll that history, as the wheel does.
- When the pane has nothing to scroll, nothing moves and the app says `Nothing to scroll — this pane has no scrollback to move through.`, the same message the TUI shows.
- **"scroll to the top"** and **"scroll to the bottom"** do not move an agent that keeps its own history, because agents use different keys to jump to either end; the app says to scroll a screen at a time instead. In a pane that shows its history in the app's terminal, such as Claude Code with its default interface, they do go to the top or the bottom.
- Scrolling a Devin pane by voice has not been checked.

In typing mode, the words are typed into the agent's prompt like the rest of what you say; turn typing mode off to scroll. When the agent's pull request is open over the pane, the words scroll the pull request page instead. When something else is open over the pane, such as Settings or a dialog, nothing scrolls and the app says to close it first. Over a pane, say "scroll down" rather than "next page" or "page down", which are for lists shown a page at a time.

The TUI has no voice control; there, `PageUp` and `PageDown` while you type in the pane do the same ([Scrolling back through a pane](../keyboard-shortcuts.md#scrolling-back-through-a-pane)).

## Pull requests

When an agent has a [pull request badge](dashboard.md#pull-requests), you can open its pull request [inside the app](dashboard.md#read-a-pull-request-in-the-app) by voice:

- **On the dashboard**, name the agent: **"open the PR for the coder"**, **"open the coder's PR"** or **"show the pull request for the reviewer"**, by its name, its role, what it is doing, or its number: **"open the PR for agent 3"** or **"open agent 3's pull request"**. **"open the PR"** without a name opens the only agent's pull request when the dashboard has one agent, and otherwise asks which agent you mean; answer with its name or its number.
- **In an agent's pane**, **"open the PR"** or **"show the pull request"** opens that agent's pull request. Name another agent, such as **"open the reviewer's pull request"**, to open that agent's instead.

When the agent has no pull request, or no agent matches the name you said, nothing opens and the app says so.

While the pull request page is open:

- **"scroll down"**, **"scroll up"**, **"scroll to the top"** and **"scroll to the bottom"** scroll the page.
- **"open it in the browser"** opens the page in your system browser and closes it in the app.
- **"close"**, **"close the PR"** or **"close the pull request"** closes the page and returns to the screen under it. Nothing happens to the pull request on GitHub.

Typing into the agent does not work while the page is open over its pane: close the page first.

## Generating a config

Say **"generate config"**, or something with the same meaning such as "create the orchestration config" or "have the coder write the project config", to open the **Generate .dot-agent-deck.toml** confirmation that the agent's **Generate config** button opens ([Orchestration → Quick setup](../orchestration.md#quick-setup)). It works on the Dashboard and in an agent's pane, with the New agent dialog closed; said elsewhere, it runs nothing and the app says where it works.

- **On the Dashboard**, name the agent by its name, its role or its number: "generate config with the tester", "generate a config with agent 3".
- **In an agent's pane**, "generate config" asks that agent, and works with **Send on-screen names** set to **Off** too. Naming another agent there sends nothing: the app answers `To generate config for this agent, say 'generate config' or press Generate config.` To ask another agent, go back to the Dashboard and name it there. In typing mode the words are typed into the agent's prompt instead; say "typing off" first.
- **"Update config"** works the same way ("update config with the tester", or "update config" in a pane). The button reads **Update config** and the confirmation **Update .dot-agent-deck.toml** when the project already has a config; either phrase opens it whichever word the button shows.

Saying it sends nothing by itself: the app answers `Confirm generating a config with <agent> — nothing has been sent yet.` (in a pane, `Confirm generating a config with the open agent — nothing has been sent yet.`), and you press **Yes** by hand. "Close" closes the confirmation the way **No** does. After **Yes**, the agent's pane opens and shows `Config request sent to the agent's inbox.`; if the request could not be sent, the app says why, as the button does. If you ask the same agent again before the first request has answered, the pane shows the answer to your latest request.

## Retrying or cancelling a deck message

When an agent's tile on the Daemons screen lists a deck message with **Retry** and **Cancel** ([Delivery in the desktop app and the TUI](../orchestration-delivery.md#delivery-in-the-desktop-app-and-the-tui)), you can choose by voice too, from the Daemons screen. Name the agent the message was sent to:

- **"retry the message to the tester"** or **"resend the tester's deck message"** opens a confirmation listing the messages it would send again, each by who sent it and its subject. A message that has run out of attempts is left out, because it can only be cancelled.
- **"cancel the message to the tester"** or **"drop the messages to the coder"** opens a confirmation listing the messages it would stop delivering. Say "message": a bare "cancel" or "never mind" closes what is on top and cancels no message.

Saying it retries or cancels nothing by itself: the app answers `Confirm retrying the deck messages to <agent> — nothing has been sent yet.` (or `Confirm cancelling …`), and you press **Retry** or **Cancel message** by hand. "Close" closes the confirmation the way **No** or **Keep it** does. Afterwards the app says what happened, in the words the tile's buttons use, with a count beside each result when the confirmation covered several messages.

- When the agent has several such messages, the confirmation covers all of them; to choose one, use its own button on the tile.
- Closing the confirmation while it is still working, or choosing another daemon while it is open, stops it before the next message; the app says how many messages it reached and why it stopped.
- If no message to that agent is waiting on you, the app says so and opens nothing. Without an agent ("retry the message"), the app asks which agent you mean.
- With **All daemons** selected, choose a daemon first. Said on the Dashboard or in an agent's pane, the app says that it works from the Daemons screen.
- With **Send on-screen names** set to **Off**, both commands are refused; use the tile's buttons instead.

## Approving project commands

While **Review project commands** is open ([Approving Project Commands](../project-trust.md)):

- Say **"approve and start"**, or any request that says *approve*, such as "approve the commands" or "I approve", to press **Approve and start**: it approves exactly the text on screen and starts the orchestration. A start that does not say *approve*, such as "start it" or "go ahead", approves nothing.
- Say **"cancel"**, **"never mind"** or **"close"** to cancel the review, which starts nothing.
- When the deck opened the review because it refused to start an orchestration ([Answering the deck's request](../project-trust.md#answering-the-decks-request)), its buttons are **Deny** and **Approve**: an *approve* request presses **Approve**, which approves the text and starts nothing itself, and "cancel", "never mind" or "close" presses **Deny**.
- While you are in an agent's pane or another dialog, such a review waits behind a **1 approval waiting** button at the top of the window: say **"show the approval"** (or "review the approval") to open it over what you are in, then answer it with **"approve and start"** or **"cancel"**. With no approval waiting, the app says so; with no review open, it says there is nothing to approve.

An approval applies only to the review that was on screen when you spoke: if it was cancelled, replaced by another, or re-shown with changed text before your words were understood, nothing is approved and the app asks you to look again.

## The star reminder

While the [star reminder](index.md#the-star-reminder) is open, say **"star the repo"** or **"star on GitHub"** to press **Star**, **"remind me later"** or **"not now"** to press **Later**, and **"don't ask again"** or **"stop asking"** to press **Don't ask again**. "Cancel", "never mind" or "close" closes it the way **Later** and `Esc` do. With no reminder showing, these commands do nothing and the app says the reminder is not showing; none of them opens the repository on its own.

## The Antigravity notice

While the [Antigravity notice](../agent-hooks.md#antigravity-cli) is open, say **"open issues"** or **"report a problem"** to press **Open issues**, and **"don't show again"** or **"stop showing this"** to press **Don't show again**. "Cancel", "never mind" or "close" closes it the way **Later** and `Esc` do. With no notice showing, these commands do nothing and the app says the notice is not showing.

## Checking a daemon's machine

On the dashboard, say **"show host"**, **"open host info"** or **"show resource usage"** to open a daemon's **Host** figures: the free disk space, load and memory its **Host** button beside the daemon's name shows ([Session Management → Check the machine a deck runs on](../session-management.md#check-the-machine-a-deck-runs-on)). Reading the button aloud works too: "Host", "Host warning" or "Host critical". So do "disk space" and "how is the machine doing?".

- With one daemon on the dashboard, its figures open.
- With several, name the one you mean, for example "show host for build box". If you do not, nothing opens and the app asks which one.
- A daemon that is not connected has no figures, and the app says so instead.

To close the figures, say **"close"**, **"close it"**, **"close host"** (the name of the figures' **X** button), **"close resource usage"** or **"hide resource usage"**; their **X**, `Esc` or a click elsewhere also closes them. If something else is open over the dashboard, such as Settings, an agent's pane or the list of commands, "close" closes that first, and the figures on the next "close". While a confirmation is open, such as the one for stopping an agent, "close" closes the confirmation, as **Cancel** does, and leaves the figures open behind it. The app does not read the figures aloud.

## Checking the counters

On the dashboard, say **"show the counters"**, **"show the stats"** or ask "how many agents are running?" to open the list under the counters button at the top of the dashboard: every count, from **AGENTS** to **DAEMONS** ([Dashboard → Check what is running](dashboard.md#check-what-is-running)). To close it, say **"close"** or **"close the counters"**; if something else is open over the dashboard, "close" closes that first. Its button, `Esc` or a click elsewhere also closes it. The app does not read the counts aloud.

## Interrupted work

When a daemon restart left work behind, its section of the dashboard shows a banner such as `3 interrupted items from before the restart` ([Interrupted Work](../interrupted-work.md)). Say **"show interrupted work"**, **"what did the restart leave behind?"** or **"show the leftovers"** to open that daemon's **Interrupted work** dialog, as the banner's **Show** does. Without a name, the app asks each connected daemon again first and opens the dialog of the one that has interrupted work. With several daemons listing interrupted work, name the one you mean, for example "show interrupted work on build box"; if you do not, nothing opens and the app asks which one.

With the dialog open:

- **"reclaim"**, **"reclaim the second one"** or **"reclaim fix-login"** checks what reclaiming that item would do and reads the answer back, such as "Reclaim would remove its worktree and keep its branch." The worktree is removed only when you confirm on screen.
- **"dismiss the first one"** or **"forget that one"** asks, in the dialog, whether to dismiss that item, naming it; it is dismissed when you confirm on screen.
- **"dismiss all"** or **"clear the list"** asks whether to dismiss every listed item; they are dismissed when you confirm on screen.
- **"show the details of the first one"**, **"show its reports"**, **"next reports"** and **"previous reports"** show an item and its kept reports on screen. The app does not read them aloud.
- **"restore the agent"**, **"bring back fix-login"** or **"resume fix-login's conversation"** opens the question that restores that item's agent ([Restore an Agent](../interrupted-work-restore.md)). **Restore and continue**, **Restore only** and **Start over in this worktree** are chosen on screen, since each starts an agent that spends credits and may push or send.

Name an item by its place in the list ("the second one", "the last one") or by its name or branch. With no item named, these act on the selected row.

**Send saved task.** After a restart, the deck brings agents back on its own, and starts over a dispatched unit it cannot bring back with its conversation without sending it its saved task ([Interrupted Work → What comes back on its own](../interrupted-work.md#what-comes-back-on-its-own)). On the dashboard, say **"send saved task"** to send that task, as the agent's **Send saved task** button does. With several agents waiting for their saved task, name the one you mean, for example "send fix-login its saved task"; with only one, "send saved task" sends that one; with several and no name, none is sent and the app says so. While a dialog is open over the dashboard, such as a confirmation to stop or upgrade, nothing is sent and the app says `Something is open over the dashboard, so no saved task was sent. Close it first.` The task is sent once.

## When a voice command does not work

What went wrong is shown beside the Voice button. Problems with setup, keys and being understood are in [Voice Control → When it does not work](voice.md#when-it-does-not-work).

| What you see | Cause | What to do |
| --- | --- | --- |
| Commands that name agents or directories never work | **Send on-screen names** is **Off**. | Set it to **On** in **Settings → Voice**, or say the number or click instead. |
| A command runs nothing and says the agent, daemon, screen or list changed | What it was about changed while the app was working out what you said, or after a numbered list appeared. | Say the command again. |
| A spoken number chooses nothing and says the numbers on screen changed | The list changed while you were saying it. | Look at the new numbers and say it again. |
| "no daemon matches …" | None of the configured daemons is called what was heard, for example a nickname. | Say the daemon's name as the **Daemon** selector shows it, or open the selector and say its number. |
| "Select daemon 13" chooses nothing and says no daemon shows 13 | The number belongs to another list, such as the directories. | Say that list's name with the number, for example "directory 13". |
| A name is refused with "is on page 2: say “next page”" | The item is on another page of a list shown in pages. | Turn to that page and say it again, or narrow a directory list with "filter …". |
