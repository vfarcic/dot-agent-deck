# Agent Cards

Agent cards are a view of the desktop app of DOT Deck (`dot-agent-deck`): each agent a daemon runs gets a card that says what it is doing, whether it needs you, and which pull requests and issues it reported, so you read many agents at a glance and act on the one that needs you without opening its terminal. Choose **Cards** in the **Table | Cards** switch on the Dashboard's top bar to see them. Click a card to open its agent's pane; the agent's report, its questions and its actions are on the pane's **Card** tab.

The cards are laid out as a tree: you see the agents you started, and you open one to see the agents it started. The TUI has no cards view, but `dot-agent-deck card list` and `card act` work from your own terminal ([In the TUI](#in-the-tui)). Which fields and actions agents can put on a card is on [Card Fields and Actions](agent-cards-catalog.md).

## What a card shows

A card holds two kinds of information, and the app labels each so you can tell them apart:

- **What the deck checked.** The agent's status (Working, Needs input, Idle, Stopped and the rest), which agent started it, the pull request of its branch, and the pull requests and issues the agent reported, looked up on GitHub by the deck. The Card tab marks them **deck checked**.
- **What the agent says.** A short summary, its own status (working, waiting, done or failed), named fields such as its progress or the pull request it opened, questions for you, and actions it suggests. These are the agent's own words and the deck does not check them. They are marked **agent says**.

An agent that has reported nothing yet still has a card, with its deck-checked status and the deck's own actions, and the words "No report from this agent yet." in its Card tab. An agent that clears its card (`dot-agent-deck card publish --clear`) goes back to that.

A card is marked **Needs you** when its agent stopped, is asking a question in its terminal or on its card, says it is waiting for you, done or failed, or is blocked. Hover the mark to see which.

The mark for a report that the agent is waiting, done or failed goes away once you have dealt with it: when the agent starts working again after that report, or when you open the agent after it (its pane in the desktop app, or in the TUI). A turn Claude Code or OpenCode starts by itself only to say that a background command (or, for Claude Code, a subagent) finished does not count as starting work again. The card keeps the report; only the mark goes, until the agent's next waiting, done or failed report. The other reasons stay for as long as they are true: a stopped agent, an unanswered question and a block keep the mark however often you open the agent. With a daemon from an earlier release, the mark stays until the agent publishes a new report.

## Switch between the table and the cards

The Dashboard's top bar has a **Table | Cards** switch. **Table** is the Dashboard you know. **Cards** shows the cards. The app remembers your choice in this window's storage, so the next time you open the Dashboard it shows the same view.

## The tree of cards

Under each daemon's header, the Cards view shows a row of cards of the same size, one for each agent nothing else started: a dispatcher, an orchestration you started yourself (its orchestrator's card), and an agent you started on its own. The agents they started are under them:

- A dispatcher's card has the agents it dispatched under it. When it dispatched an orchestration, that orchestration's orchestrator is under the dispatcher, and its roles are under the orchestrator.
- An orchestrator's card has the orchestration's roles under it.
- A card whose starter was closed moves up to the top row.

Press the arrow on a card to open it and see the agents under it, and press it again to close it. A card under another one opens the same way, as deep as the agents go; a card with no agents under it has no arrow.

The cards in the top row fill a row and wrap to the next, in the order their agents started, and they do not move when a status changes, when an agent comes to need you, or when you open one. An open card's tree is drawn below its row in a box of its own, with the card's name at its top left, joined to the card by a line; inside the box, the cards under it sit side by side and wrap into more rows as needed, each row hanging from its card by a line, so you can tell which card started which. Every box has the same plain background, so the colour on a card always means its status.

A closed card with agents under it tells you about them:

- **Its colour** is the most urgent status among the card and the agents under it, so a dispatcher whose unit needs input is coloured as needing input. The order, most urgent first: Needs input, Blocked, Error, Waiting, Working, Thinking, Compacting, Idle, Stopped.
- **A bar** shows how many agents under it are in each status, in the same colours.
- **A line** such as "4 under it · 1 needs you" counts the agents under it, at any depth, and how many of them need you.

These update while you watch. An open card keeps its bar and line and takes its own status's colour, since the agents under it are on screen. The app remembers which cards you opened, for each daemon, in this window's storage, as long as that daemon has not been restarted.

### Needs you only

**Needs you only** is in the **⋯** menu at the right end of the Dashboard's top bar, beside **Refresh**. A small number on that **⋯** says how many agents need you. Choose **Needs you only** and the Cards view opens the way to each card that needs you and fades the cards that neither need you nor lead to one. A tick beside it in the menu, and a **Needs you only ×** chip beside **Filter**, show that it is on. Press the chip, or choose the item again, to show all the cards as usual.

While it stays on, a card that comes to need you is opened up to as well. A tree you close stays closed until an agent under it newly needs you.

It works in the Table view too, where it lists only the agents that need you and the agents above them in their tree, and hides the other rows instead of fading them. Switching between the views keeps it. When nothing needs you, the Dashboard says so.

### The dashboard's filter

The Dashboard's filter applies to the cards as it does to the table rows: with a status, kind, agent type, daemon or search text chosen, only the cards of the agents it shows are on screen. A card whose starter the filter hides is drawn in the top row until you clear the filter.

### A daemon from an older release

A daemon from a release before the tree was added sends no tree: the app shows its cards side by side, without the bar, the counts or checked pull requests and issues, and says "This daemon is older than the app, so its cards are shown side by side rather than as a tree." Update `dot-agent-deck` on the machine that daemon runs on to get the tree. A daemon from a release before cards were added has no cards and keeps its usual table.

## What is on a card

Each card has fixed-size lines, so cards line up and stay the same size whatever their agents report. A line too long for the card is cut short, and hovering it shows all of it.

- **The agent's name.** Click it to open the agent's pane, as clicking anywhere else on the card does.
- **What it is** — dispatcher, orchestrator, role or agent — then its status in the same words as the table and the TUI.
- **A bell** when it needs you. Hover it to see why.
- **A checkbox**, on each card whose daemon can send one action to many agents. Tick it to select the card ([Send one action to many agents](#send-one-action-to-many-agents)). Ticking it does not open the card.
- **The pull requests and issues the agent reported, as the deck checked them** ([Pull requests and issues on a card](#pull-requests-and-issues-on-a-card)). When there are more than fit, **+N** counts the rest; press it to open the agent's Card tab at its list of them.
- **An issue's labels**, as small chips in each label's colour on GitHub. When there are more than fit, **+N** counts the rest, and hovering it names them.
- **The bar and count** of the agents under it, on a card that has any.
- **Close**, the **×** button, which closes the agent: it shows what is still pending and asks before it closes anything. It is disabled when the agent cannot be closed from its card, and hovering it says why.
- **An icon for each action the agent offers right now**, at the bottom right, in a tinted box: **Go ahead**, **Merge it** and any other action that sends the agent a message. A card shows up to three icons; **+N** opens the agent's Card tab at its actions, which has them all. An action placed **Only in the Card tab** has no icon on the card.

**Pressing an action icon.** Hover an icon, or reach it with `Tab`, to see the action's label, the exact text it sends, whether it asks before sending, and why it is disabled when it is (`Esc` hides it). Pressing it sends an action from your catalog straight away; an action that asks first, an action whose text the agent wrote, and a text the hover cannot show whole open a review first, so nothing is sent until you press **Send** ([Review before sending](#review-before-sending)). A reply in your own words, **Open** and the answers to the agent's questions are not icons: you type a reply into the agent's terminal, the card itself opens the agent, and the answers are buttons in the Card tab.

Click anywhere else on a card to open the agent's pane, on its terminal, ready for you to type. From the keyboard, press `Tab` to reach a card's controls: its checkbox, its name, the tree's arrow, **Close**, its status line (which opens the agent too), its pull request and issue badges, its action icons and **+N**. Each other control does only its own thing: ticking the checkbox, pressing **Close** or an action icon, or clicking a badge opens no pane.

The agent's summary, progress, next step, agent type (such as Claude Code or Codex) and other fields are not on the card: they are in its Card tab. Each daemon keeps its own section and header, with its **Stop daemon**, **Upgrade**, host figures and **New agent** buttons, in both views.

**In the Table view**, a row whose card needs you shows an amber **Needs you** badge after the agent's name; hover it to see why. The row's **⋯** menu has **Show card**, which opens that agent's pane, and the action the agent most needs from you, such as the answer to its question; choosing it sends nothing yet, but opens the agent's pane under a review of exactly what it sends.

## Pull requests and issues on a card

When an agent reports a pull request or an issue on its card, the deck looks it up on GitHub itself and shows what GitHub says, not what the agent wrote. A pull request shows the same badge as the Dashboard's [pull request badge](dashboard.md#pull-requests): its state, its CI checks and its review. An issue shows its number, whether it is open or closed, and its labels in their GitHub colours. Hover a badge to read it in words, with when the deck checked it and what the agent wrote. The deck checks open pull requests and issues again from time to time, and stops checking one that is merged or closed after a while.

Click a badge to open GitHub's page for it inside the app ([Read a pull request in the app](dashboard.md#read-a-pull-request-in-the-app)). The page opens in front of the Dashboard, or of the agent's pane when you click it in the Card tab; closing the page takes you back. This works on a stopped agent's card as well, for as long as the daemon lists that card. If the page cannot be opened, the app says why, for example "That card is no longer on its daemon, so its page was not opened."

What the deck reads, and how:

- It reads the `pull-request` and `issue` fields, and any other field of type `pull_request` or `issue`, whether the catalog defines it or the agent reports it as a custom field. A number such as `#123` in the agent's summary or other text is not read: ask the agent to put it in one of those fields.
- It reads `#123`, `owner/repo#123` and a github.com address such as `https://github.com/owner/repo/pull/123` or `https://github.com/owner/repo/issues/123`. A plain `#123` means that number in the repository the agent is working in, the GitHub `origin` of its folder. An address says for itself whether it is a pull request or an issue.
- It looks them up with the `gh` command on the machine the daemon runs on, with that machine's GitHub login. That is the machine that needs `gh` installed and logged in, not the one you run the app on.

Until the first lookup finishes, the badge reads **checking…**. A badge marked **stale** shows what the deck found last time, because its latest check failed; hover it to see when that was. When the deck could not check one, the card says why in a few words, with the full sentence when you hover it and in the Card tab:

| The card shows | What it means | What to do |
| --- | --- | --- |
| no GitHub access | `gh` is missing or not logged in on the deck's host. | Install `gh` on the machine the daemon runs on and run `gh auth login` there. |
| not found or private | GitHub has nothing by that number that the deck's login can see. It may not exist, or it may be private to a login the deck's host does not use. | Check the number and the repository. For a private repository, log `gh` in on the deck's host with an account that can see it, or give its token access to that repository. |
| GitHub rate limit | The deck's host has used up its GitHub requests for now. | Wait: the deck tries again later by itself. |
| check failed | The deck's host could not check it for another reason, such as a repository that was renamed or moved. | Read the deck's log ([Troubleshooting → Enabling Debug Logs](../troubleshooting.md#enabling-debug-logs)). For a renamed repository, ask the agent to report the repository's current name. |
| not a GitHub reference | The agent wrote something the deck cannot read as a GitHub pull request or issue, or a `#123` in a folder with no GitHub `origin`. | Ask the agent to report `#123` (in a folder with a GitHub `origin`), `owner/repo#123` or the github.com address. |

## The Card tab

An agent's pane has a **Card** tab beside its **Terminal** tab, showing the agent's card in the terminal's place. Click **Card** to see it, and **Terminal** to go back; the agent's terminal keeps running underneath and keeps its size, so switching never disturbs the agent.

The pane opens on **Terminal** however you open it, and the app does not remember that you last looked at the card. Two ways in open on **Card**, because they ask for the card itself: a card's **+N** (at its list of pull requests and issues, or at its actions), and saying "show the coder's card" from anywhere on the Dashboard. While the agent needs you, the **Card** tab shows a bell, and a screen reader reads it as "Card, needs you".

The Card tab has two labelled parts:

- **Status**, marked **deck checked**: the deck's status and the agent's type, why an orchestration role exited and its last output, the pull request of its branch, the **Pull requests and issues** it reported, and **Sent from this card**, the last actions you sent the agent, each with the exact text, how it reached the agent and where it is now (with a **Cancel** while it waits to be typed).
- **Report**, marked **agent says**: its summary and its own status, or "No report from this agent yet.", why it needs you, its fields, and its questions, each with its answers as buttons. A field is shown as text: a web address in one is not a link, so select and copy it to open it.

Under them, **Actions** holds an icon for each action the agent offers, the same icons as on the card, including the ones placed **Only in the Card tab**, and under the icons what became of each one you pressed. Beside the **Actions** heading, **Edit** opens the [Card actions editor](agent-cards-catalog.md#the-card-actions-editor) of the agent's daemon. The deck's own actions are not repeated: the pane itself is **Open**, you reply by typing into the agent's terminal, and the pane's **Close agent** closes it.

**Pull requests and issues** lists each pull request and issue the agent reported, in the order of its fields: its badge, what the deck found with its title on GitHub, an issue's labels, when the deck checked it or why it cannot be checked, and what the agent wrote, marked **agent says**.

The Card tab updates while you look at it, and the pane never switches tabs by itself, even when the agent comes to need you. If the agent's card goes, or its daemon stops answering, the Card tab says the card is not available right now, with none of its actions, until the daemon answers again.

**A card whose agent has gone**, such as an orchestration role that exited, opens a pane of its own on its **Card** tab: the header names the agent with the status it last had and offers the moves between agents and **Back to dashboard**, but no **Close agent**. The Card tab shows why the role exited, its last output, its pull requests and issues and its report, but none of its actions or answers, since there is no agent to send them to. An agent that ends while you have its pane open turns into this pane.

**Moving between agents.** The pane's header has **Previous agent** and **Next agent**, which open the previous and next agent's pane in the tree's order (closed trees included), and **Next needing you**. The pane opens with the keyboard in its terminal, where `[`, `]` and `n` are the agent's; press `Ctrl+D` to move the keyboard out of the terminal, as in the TUI, and they do the same as the buttons (so they do after a click on the header or on one of these buttons). `Ctrl+D` again puts the keyboard back in the terminal. **Back to dashboard** leaves the pane, and so does `Escape` while the keyboard is outside the terminal.

The Card tab is in the desktop app only. A daemon from a release before cards were added has no cards, and its agents' panes have no **Card** tab.

## Review before sending

Some actions show you exactly what they will do before anything is sent, in a small review over the Dashboard or the agent's pane:

- An action whose text the agent wrote, such as one it suggested that is not in your catalog or an answer to one of its questions, opens the review with the whole text, and **Send** there sends it. Actions from your catalog send when you press them.
- An action marked **Asks you to confirm first**, and closing the agent with the card's **×**, show you exactly what will be sent or done and ask first. Closing tells you what is still pending, such as an unanswered question or an open pull request.
- An icon whose text its hover could not show whole, and the action a table row's menu offers, open the review too.

The text is shown exactly as it is sent, set off as a quotation. Characters you could not otherwise see, such as a tab or one that changes the direction of the text, are shown as a boxed code between `⟦` and `⟧`, like `⟦tab⟧` or `⟦U+202E⟧`, with a note saying what the codes mean; hover a code to see what it stands for. Nothing is left out.

If the agent changes the action while the review is open, the review shows the new text, says it changed, and sends nothing until you confirm you have read it. An icon pressed after the agent changed its action is refused, and nothing is sent. After **Send**, the review keeps the text it sent and says what happened, and closes with **Close**; **Cancel** or `Escape` closes it without sending. Actions that send the agent a message are disabled while the agent is not running, and say so.

**How a press reaches the agent.** It reaches the agent as your own input, as a press on the Fleet view does ([How a press reaches the dispatcher](../fleet-view.md#how-a-press-reaches-the-dispatcher)): on Claude Code, Codex and Antigravity the deck types its text into the agent's input box once the agent is idle and the box is empty, and on OpenCode and Pi it sends the text as your own message once the agent is idle. On Devin, on an agent the deck can't identify, and on an OpenCode or Pi agent started with the deck's integration from an earlier release (restart it from the deck to update it), it goes to the agent's inbox. A press made while the agent is busy waits its turn. **Sent from this card** says where it is:

- **Waiting** and why (the agent is busy, you have text in its input box, and so on), with a **Cancel** that takes it off the queue so nothing of it is sent;
- **Typing into its input box…**, **Delivered**, or **Typed, not confirmed — check its pane**;
- **Not confirmed: it may have reached** the agent (on OpenCode and Pi, when the deck cannot tell whether the press started the agent's turn; it is not sent again on its own, so check the pane before you press it again);
- **Not sent** and why, such as **the text was left in its input box**, which you then submit or delete in the agent's pane; or **Cancelled: nothing was sent**;
- for a press sent to the inbox: **Queued for the agent**, **Delivered to the agent**, **Not delivered** with the reason, or **Delivery uncertain**, when you can retry or cancel it in the agent's inbox.

By voice, "cancel my press to the coder" cancels the press to that agent that is still waiting, when there is exactly one. A press still waiting when the deck's daemon restarts is dropped and not typed later.

**What is sent, and to whom.** An action is sent to the agent whose card it is on, and only to that agent, with exactly the text the card showed you. If the agent was replaced (its pane restarted) after you opened its card, or the daemon restarted, the action is refused rather than sent to whichever agent has its place now. A press typed into the agent's input box or sent as your message reaches the agent as your own input: it is the text you reviewed on the card, with nothing added, so read an agent-worded action before you press it. Only a press that goes to the agent's inbox carries a mark that the text is, or quotes, what the agent itself wrote, so it does not take its own words for yours. The deck refuses a card whose own action or answer starts with `/`, `!` or `#` (typed into an input box, those run a command), and one whose actions, answers, labels or questions hold a character you cannot see or one that changes the order text reads in.

## Send one action to many agents

You can send one action to many agents at once, for example **Go ahead** to every agent in an orchestration, or **Close** to a handful of finished agents. A batch shows you who gets what before anything is sent.

**Select the cards.** Tick the checkbox on the cards you want. A bar appears at the bottom of the Dashboard, saying how many cards are selected, with an icon button for each action the selected cards offer, **Clear**, which unticks them all and hides the bar, and a sliders button, **Edit card actions**, which opens the [Card actions editor](agent-cards-catalog.md#the-card-actions-editor) of the selected cards' daemon (or a menu of their daemons). Selecting a closed card selects every agent under it as well, however deep, so ticking one closed card is how you send an action to an agent and everything under it; with its tree open, its checkbox selects that card alone. Hover a batch button to see the text it sends, or that the text differs per agent.

**Confirm.** A confirmation opens before anything is sent, even for an action that would otherwise send straight away. It lists:

- each agent that gets the action, with the exact text it will receive, as a quotation marked **agent says** or **catalog**. Agents that get the same text are listed under it once; with more than ten, **+N more** names the rest;
- the agents that are skipped, as a line counting them by reason, such as "214 skipped: 180 don't offer Go ahead, 34 aren't running". Press it to list them, grouped by reason.

When the batch reaches agents on more than one daemon, each agent says which daemon it is on. A daemon that cannot be reached, does not answer or refuses the batch has its agents listed as skipped with the reason, and the batch still goes to the others. When the agents get more than one different text, **Send** waits until each text has been on screen: scroll through the list or press **Show next text** ("Scroll to see all 3 texts" says how many are left).

**Send.** Press **Send**, or **Cancel** (or `Escape`) to send nothing. While it sends, the dialog stays open and another batch cannot start. Then it shows what happened for each agent, with a count of each:

- **Queued for the agent**: the deck took its text, to type in once the agent is idle or to put in its inbox; the agent's card shows under **Sent from this card** where it is;
- **Closed**, or **Failed** with the reason. An agent whose action changed after the confirmation opened, or whose daemon restarted, gets nothing and is marked **Failed**;
- **No answer**: a daemon stopped answering or its connection broke after the batch was sent to it, so it may still deliver. Check those agents' cards before you send again. The app stops waiting after at most three minutes.

Nothing is sent again on its own, and one agent failing does not stop the others. **Open**, a reply in your own words, and the answers to one agent's own question are not offered for a batch. A daemon from an earlier release does not offer batches: its cards have no checkbox.

## By voice

With voice control on, you can say:

| Say | What happens |
| --- | --- |
| "show cards", "show the table" | Switches the Dashboard's view. |
| "show the coder's card" | Opens that agent's pane on its **Card** tab, from anywhere on the Dashboard, another agent's pane included. |
| "open the dispatcher's tree", "close the dispatcher's tree" | Opens or closes the tree under that agent's card, opening the way down to it when it is inside a closed tree. |
| "open the pull request on the coder's card", "open the issue on the coder's card" | Opens, inside the app, the first pull request or issue that agent reported that the deck could check. |
| "next agent", "previous agent" | In an agent's pane, opens the next or previous agent's pane. |
| "next one that needs me" | Opens the pane of the next agent that needs you. |
| "only the ones that need me", "show all cards", "show every agent" | Turns **Needs you only** on or off, keeping the view you are on. While it is off, "show all cards" on the Table view switches to the Cards view. |
| "show the card" | In an agent's pane, switches to its **Card** tab. |
| "close the card", "show the terminal", "back to the terminal" | In an agent's pane, switches back to **Terminal**. "Back to dashboard" or "close" leaves the pane. |
| "open the coder" | Opens that agent's pane on its **Terminal** tab. |
| "cancel my press to the coder" | Cancels the press to that agent that is still waiting to be typed. With an agent's pane open, "cancel my press" means that agent. When none or more than one waits, nothing is cancelled and the app says so. |
| "press go ahead on the coder's card", "answer main to the coder", "press close on the coder's card" | Presses that action or answer, named by the label on its button. Close, and an action that asks first or whose text the agent wrote, open the review. |
| "go ahead on everything under the dispatcher", "close every agent under the planner" | Starts a batch for that agent and the agents under it, and opens its confirmation. |
| "select the coder's card", "add the tester to the selection", "unselect the tester's card" | Selects that agent's card for a batch, or takes it out, as its checkbox does. Say "card" or "selection": "select the coder" on its own opens the coder. |
| "clear the selection", "deselect all the cards" | Unticks the selected cards and hides the selection bar. |
| "go ahead on the selected agents", "close the selected ones" | Starts a batch for the selected agents and opens its confirmation. |
| "open card actions", "open card actions on build box" | Opens the **Card actions** editor of that daemon; its other voice commands are on [Card Fields and Actions](agent-cards-catalog.md#the-card-actions-editor). |

In an agent's pane opened from the Daemons screen, the commands that move between agents, show an agent's card, press a card's action or open the **Card actions** editor do nothing: the app says they work in a pane opened from the Dashboard. If the dashboard's filter hides the card whose tree you asked to open, the app opens it anyway and tells you to clear the filter. With **All daemons** selected, you can name an agent on any daemon the Dashboard shows; when the name fits agents on more than one daemon, the app asks which, or add the daemon's name, as in "show the coder's card on build box" ([Naming an agent](voice-commands.md#naming-an-agent)).

**What voice sends by itself.** Voice sends an action straight away only when its text comes from your catalog and it does not ask first. An action the agent suggested or worded and each answer to one of its questions open the review, and you press **Send** (an answer the agent gave no text of its own sends `Answer to your question "<question>": <answer>`). Closing an agent, an action that asks you to confirm, and a batch are not done by voice alone either. To reply in your own words, open the agent ("open the coder") and say "tell it …": outside typing mode, your words are typed into its terminal and sent after a five-second countdown that speaking again stops ([Typing into an agent](voice-typing.md)).

## Which agents publish a card

An agent publishes its card by running `dot-agent-deck card publish` in its pane, so a supported agent that can run a command (Claude Code, Codex, OpenCode, Pi and Devin) can publish one. An agent kept by its own sandbox from running `dot-agent-deck` cannot, and its card shows only what the deck checked.

When the deck dispatches work, the task it gives the agent explains how to keep its card current and lists the fields and actions it can use. An agent you start yourself is not told: ask it to run `dot-agent-deck card publish --help` and `dot-agent-deck card catalog`. Publishing a card notifies nobody; it is not the agent's report that its task is done.

## Choose the fields and actions agents use

The fields agents fill in and the actions they can offer you come from a catalog. The deck's defaults are the fields `progress`, `next-step`, `details`, `pull-request`, `issue` and `links`, and the actions **Go ahead** and **Merge it**; `dot-agent-deck card catalog` prints the catalog the daemon uses. Change the actions in the desktop app with **Card actions** in a daemon's **⋯** menu, or change fields and actions in the `[catalog]` table of `~/.config/dot-agent-deck/config.toml`: both are on [Card Fields and Actions](agent-cards-catalog.md).

## In the TUI

The TUI does not show cards or draw the tree, and its agent pane has no Card tab; its dashboard keeps showing each agent's status. Opening an agent's pane in the TUI (`Enter` on its card, or its number) counts as opening it, so it clears the same **Needs you** in `card list` and in the desktop app. Sending one action to many agents and the **Card actions** editor are in the desktop app only; in the TUI, change card actions in the `[catalog]` table of the user configuration file ([In the file](agent-cards-catalog.md#in-the-file)).

From any shell on the machine, `dot-agent-deck card list` prints each card as JSON, with the same status, needs-you reasons and actions the app shows, and the tree the app draws: `parent` names the key of the card that started it (a card with no `parent` is in the top row), `kind` says whether it is a dispatcher, orchestrator, role or agent, `rollup` counts the agents under it by status with the most urgent one and how many need you, and `checked_refs` lists the pull requests and issues the agent reported, each with what the agent wrote and what the deck found, including an issue's `labels`. The cards are listed in the tree's order, each before the agents it started.

`dot-agent-deck card act` presses one action, the same way the desktop app does:

```sh
dot-agent-deck card act --entry <key> --action <id> --token <token> --instance <instance_id>
```

Take every value from `card list`: the card's `key`, the action's `id` and `token`, and the list's `instance_id`. The token says which version of the action you read, so if the agent changed the action since, nothing is sent and the command says so; list the cards again. Add `--confirm` for an action that asks for confirmation and `--text` for **Reply**.

- Standard output is `Sent to <name>: message <id> (queued).`, and with `--json` the fields `outcome` (`sent`) and `message_id`. A second line on standard error says how the press goes: typed into the agent's input box once it is idle, sent as your message, or sent to its inbox and why.
- For a press typed or sent as your message, the id starts with `t-` and is the one **Sent from this card** lists it under; it is not a message in the agent's inbox. With `--json`, such a press also carries `delivery_id`, `route` (`typed` or `native`), `state` (such as `waiting`) and `typed_text`, the exact text it types.
- Run `card act` from your own shell, not from an agent's pane: the deck refuses it there, so that one agent does not press another agent's buttons by mistake.

## Sections that moved to other pages

These headings moved to other pages; each keeps a pointer here so older links still land.

### The Card actions editor

Moved to [Card Fields and Actions](agent-cards-catalog.md#the-card-actions-editor).

### In the file

Moved to [Card Fields and Actions](agent-cards-catalog.md#in-the-file).
