# Agent Cards

Agent cards are a view of the desktop app of DOT Deck (`dot-agent-deck`): each agent gets a card that says what it is doing, whether it needs you, and which pull requests and issues it reported, so you can read many agents at a glance and act on the one that needs you without opening its terminal. Choose **Cards** in the **Table | Cards** switch on the Dashboard's top bar; click a card to open its agent's pane.

The cards form a tree: you see the agents you started, and open one to see the agents it started. The TUI has no cards view, but `dot-agent-deck card list` and `card act` work from a terminal ([In the TUI](#in-the-tui)). Which fields and actions agents can use is on [Card Fields and Actions](agent-cards-catalog.md).

## What a card shows

A card holds two kinds of information, labelled apart:

- **deck checked**: the agent's status (Working, Needs input, Idle, Stopped and the rest), which agent started it, the pull request of its branch, and the pull requests and issues it reported, as the deck looked them up on GitHub.
- **agent says**: the agent's own summary, its own status (working, waiting, done or failed), named fields such as its progress, questions for you, and actions it suggests. The deck does not check these.

An agent that has reported nothing still has a card, with its checked status, the deck's own actions and "No report from this agent yet." (`dot-agent-deck card publish --clear` returns a card to that).

A card is marked **Needs you** while its agent waits on you to act: it asks a question, says it is waiting or failed, or is blocked; hover the mark to see which. A waiting or failed mark goes once you open the agent (in either client) or it starts working again; the report stays. An unanswered question and a block keep the mark while they last. A **done** report does not raise the mark by itself, because the agent has finished rather than waiting on you; a question or a block on the same agent still does. A stopped agent is never marked or counted, even with a question still open, since it can no longer act on your answer; its card reads **stopped**.

## Switch between the table and the cards

The **Table | Cards** switch on the Dashboard's top bar chooses the view, and the app remembers it.

## The tree of cards

Under each daemon's header, the top row holds a card for each agent nothing else started: a dispatcher, the orchestrator of an orchestration you started, or an agent you started on its own. A dispatcher has the agents it dispatched under it, and an orchestrator has its roles; a card whose starter was closed moves to the top row. Press a card's arrow to open or close the cards under it, as deep as they go.

Top-row cards keep the order their agents started in; they do not move when a status changes. An open card's tree is drawn below its row in a box joined to it by a line.

A closed card with agents under it shows:

- **Its colour**: the most urgent status among it and the agents under it, in this order: Needs input, Blocked, Error, Waiting, Working, Thinking, Compacting, Idle, Stopped.
- **A bar** of how many agents under it are in each status.
- **A line** such as "4 under it · 1 needs you".

The app remembers which cards you opened, per daemon, until that daemon restarts.

### Needs you only

Choose **Needs you only** in the **⋯** menu beside **Refresh** (a number on it says how many agents need you). The Cards view opens the way to each card that needs you and fades the rest; a card that comes to need you later is opened up to as well. A **Needs you only ×** chip beside **Filter** turns it off. In the Table view it lists only those agents and the agents above them.

### The dashboard's filter

The Dashboard's filter hides cards as it hides table rows. A card whose starter the filter hides is drawn in the top row until you clear the filter.

### A daemon from an older release

A daemon without the tree shows its cards side by side, without bars, counts or checked pull requests and issues, and the app says "This daemon is older than the app, so its cards are shown side by side rather than as a tree." A daemon without cards keeps its table. Update `dot-agent-deck` on that daemon's machine.

## What is on a card

Cards are all the same size; a line too long is cut short and hovering shows all of it.

- **The agent's name**, and **what it is** (dispatcher, orchestrator, role or agent) with its status.
- **A bell** when it needs you; hover it to see why.
- **A checkbox** to select it for a [batch](#send-one-action-to-many-agents).
- **Its pull requests and issues**, as the deck checked them, with an issue's labels in their GitHub colours. **+N** opens the Card tab at the rest.
- **The bar and count** of the agents under it.
- **Close** (**×**), which shows what is still pending and asks before closing the agent.
- **Up to three action icons**, such as **Go ahead** and **Merge it**; **+N** opens the Card tab at all of them. An action placed **Only in the Card tab** has no icon.

Hover an action icon, or `Tab` to it, to see its label, the exact text it sends, whether it asks first, and why it is disabled. A catalog action sends when pressed; an action that asks first, one the agent worded, or a text too long for the hover opens a [review](#review-before-sending). Click elsewhere on the card to open the agent's pane on its terminal, ready for you to type. The agent's summary, progress, next step and other fields are in the Card tab.

**In the Table view**, a row whose card needs you shows an amber **Needs you** badge. The row's **⋯** menu has **Show card** and the action the agent most needs, which opens a review of exactly what it sends.

## Pull requests and issues on a card

When an agent reports a pull request or an issue, the deck looks it up on GitHub and shows what GitHub says, not what the agent wrote. A pull request shows the Dashboard's [pull request badge](dashboard.md#pull-requests); an issue shows its number, whether it is open or closed, and its labels. Hover a badge for details and when it was checked. Click it to open GitHub's page inside the app ([Read a pull request in the app](dashboard.md#read-a-pull-request-in-the-app)).

What the deck reads:

- The `pull-request` and `issue` fields, and any other field of type `pull_request` or `issue`. A number in the agent's summary is not read: ask the agent to put it in one of those fields.
- `#123`, `owner/repo#123`, or a github.com address such as `https://github.com/owner/repo/pull/123` or `https://github.com/owner/repo/issues/123`. A plain `#123` means the repository of the agent's folder (its GitHub `origin`).
- It looks them up with `gh` on the machine the daemon runs on, so that machine needs `gh` installed and logged in.

A badge reads **checking…** until the first lookup finishes, and **stale** when the latest check failed. When the deck cannot check one, the card says why:

| The card shows | What to do |
| --- | --- |
| no GitHub access | Install `gh` on the daemon's machine and run `gh auth login` there. |
| not found or private | Check the number and repository. For a private repository, log `gh` in on the daemon's machine with an account that can see it. |
| GitHub rate limit | Wait: the deck tries again by itself. |
| check failed | Read the deck's log ([Troubleshooting → Enabling Debug Logs](../troubleshooting.md#enabling-debug-logs)); for a renamed repository, ask the agent to report its current name. |
| not a GitHub reference | Ask the agent to report `#123` (in a folder with a GitHub `origin`), `owner/repo#123` or the github.com address. |

## The Card tab

An agent's pane has a **Card** tab beside **Terminal**. Switching tabs does not disturb the agent's terminal. The pane opens on **Terminal**, except from a card's **+N** or by saying "show the coder's card". While the agent needs you, the tab shows a bell.

- **Status** (**deck checked**): the deck's status and agent type, why an orchestration role exited and its last output, the branch's pull request, **Pull requests and issues** with what the deck found and what the agent wrote, and **Sent from this card**, your last actions with their exact text and where each is now (**Cancel** while it waits).
- **Report** (**agent says**): the summary and its own status, why it needs you, its fields (shown as text, so copy a web address), and its questions with their answers as buttons.
- **Actions**: an icon for every action, including those placed **Only in the Card tab**, and what became of each press. **Edit** beside it opens the [Card actions editor](agent-cards-catalog.md#the-card-actions-editor).

The tab updates while you look and never switches by itself. If the card or its daemon goes, it says the card is not available right now. A card whose agent has gone, such as an exited role, opens a read-only pane on its **Card** tab, without actions or **Close agent**.

**Previous agent**, **Next agent** and **Next needing you** in the header (`[`, `]` and `n` outside the terminal) move through the tree's order. The pane opens with the keyboard in its terminal; press `Ctrl+D` to move it out, as in the TUI, and `Ctrl+D` again to type. The Card tab is in the desktop app only.

## Review before sending

Some presses show exactly what they will do before anything is sent: an action whose text the agent wrote (a suggestion not in your catalog, or an answer to its question), an action marked **Asks you to confirm first**, closing an agent with the card's **×** (which lists what is still pending), a text the hover could not show whole, and a table row's menu action.

The text is shown exactly as sent. Characters you could not otherwise see are shown as boxed codes such as `⟦tab⟧` or `⟦U+202E⟧`. If the agent changes the action while the review is open, the review shows the new text and waits for you to confirm you read it. **Send** sends it; **Cancel** or `Escape` sends nothing. Actions that message the agent are disabled while it is not running.

**How a press reaches the agent.** It arrives as your own input, once the agent is idle, as a [Fleet view press](../fleet-view.md#how-a-press-reaches-the-dispatcher) does; on Devin, or an agent the deck cannot identify, it goes to the agent's inbox. **Sent from this card** shows where it is: **Waiting** (with why, and **Cancel**), **Typing into its input box…**, **Delivered**, **Typed, not confirmed — check its pane**, **Not confirmed: it may have reached** the agent (check the pane before pressing again), **Not sent** with why (such as **the text was left in its input box**), or **Cancelled: nothing was sent**; for the inbox, **Queued for the agent**, **Delivered to the agent**, **Not delivered** or **Delivery uncertain**. A press still waiting when the daemon restarts is dropped.

An action goes only to the agent whose card it is on, with exactly the text you saw. If the agent's pane restarted or the daemon restarted since, it is refused. Read an agent-worded action before pressing it: it reaches the agent as your own words. The deck refuses a card whose action or answer starts with `/`, `!` or `#`, or that holds invisible or text-reordering characters.

## Send one action to many agents

Send one action, such as **Go ahead** or **Close**, to many agents at once.

1. **Select the cards.** Tick their checkboxes. Ticking a closed card selects every agent under it too; with its tree open, it selects that card alone. A bar at the bottom shows how many are selected, a button per action they offer, **Clear**, and **Edit card actions**.
2. **Confirm.** A confirmation lists each agent with the exact text it will receive, marked **agent says** or **catalog**, and a line of skipped agents by reason, such as "214 skipped: 180 don't offer Go ahead, 34 aren't running". Agents on a daemon that cannot be reached are skipped. When agents get different texts, **Send** waits until each has been on screen (**Show next text**).
3. **Send**, or **Cancel**. The dialog then shows, per agent, **Queued for the agent**, **Closed**, **Failed** with the reason, or **No answer** (a daemon stopped answering, so it may still deliver; check the cards before sending again).

Nothing is resent on its own, and one failure does not stop the others. **Open**, your own reply and answers to a question are not offered for a batch. A daemon from an earlier release shows no checkboxes.

## By voice

With voice control on, you can say:

| Say | What happens |
| --- | --- |
| "show cards", "show the table" | Switches the Dashboard's view. |
| "show the coder's card" | Opens that agent's pane on its **Card** tab. |
| "open the dispatcher's tree", "close the dispatcher's tree" | Opens or closes the tree under that card. |
| "open the pull request on the coder's card", "open the issue on the coder's card" | Opens the first checked pull request or issue in the app. |
| "next agent", "previous agent", "next one that needs me" | Moves to another agent's pane. |
| "only the ones that need me", "show all cards" | Turns **Needs you only** on or off. |
| "show the card", "show the terminal" | Switches the pane's tab. |
| "cancel my press to the coder" | Cancels that agent's waiting press, when there is exactly one. |
| "press go ahead on the coder's card", "answer main to the coder" | Presses that action or answer by its label. |
| "go ahead on everything under the dispatcher", "go ahead on the selected agents" | Starts a batch and opens its confirmation. |
| "select the coder's card", "clear the selection" | Selects or clears cards for a batch. |
| "open card actions on build box" | Opens that daemon's **Card actions** editor. |

With **All daemons** selected, add the daemon's name when an agent's name fits several, as in "show the coder's card on build box" ([Naming an agent](voice-commands.md#naming-an-agent)). These commands work in a pane opened from the Dashboard, not from the Daemons screen.

Voice sends an action straight away only when its text comes from your catalog and it does not ask first. Agent-worded actions and answers open the review; closing, confirm-first actions and batches need your press. To reply in your own words, say "open the coder", then "tell it …" ([Typing into an agent](voice-typing.md)).

## Which agents publish a card

An agent publishes its card by running `dot-agent-deck card publish`, so Claude Code, Codex, OpenCode, Pi and Devin can publish one when nothing stops them from running `dot-agent-deck`; otherwise the card shows only what the deck checked. A dispatched agent is told how to keep its card current. An agent you start yourself is not: ask it to run `dot-agent-deck card publish --help` and `dot-agent-deck card catalog`. Publishing a card notifies nobody.

## Choose the fields and actions agents use

The deck's default catalog has the fields `progress`, `next-step`, `details`, `pull-request`, `issue` and `links`, and the actions **Go ahead** and **Merge it**. `dot-agent-deck card catalog` prints the catalog the daemon uses. Change actions with **Card actions** in a daemon's **⋯** menu, or fields and actions in the `[catalog]` table of `~/.config/dot-agent-deck/config.toml` ([Card Fields and Actions](agent-cards-catalog.md)).

## In the TUI

The TUI shows no cards and no Card tab. Opening an agent's pane in the TUI clears the same **Needs you** as in the desktop app. Batches and the **Card actions** editor are desktop-only; in the TUI, edit the `[catalog]` table ([In the file](agent-cards-catalog.md#in-the-file)).

From a shell, `dot-agent-deck card list` prints each card as JSON in the tree's order: `parent` (the key of the card that started it), `kind`, `rollup` (counts under it by status), `checked_refs` (reported pull requests and issues with what the deck found), the actions, and the needs-you reasons.

`dot-agent-deck card act` presses one action, as the desktop app does:

```sh
dot-agent-deck card act --entry <key> --action <id> --token <token> --instance <instance_id>
```

Take the values from `card list`: the card's `key`, the action's `id` and `token`, and the list's `instance_id`. If the agent changed the action since, nothing is sent; list the cards again. Add `--confirm` for an action that asks first and `--text` for **Reply**. It prints `Sent to <name>: message <id> (queued).` (`--json` for fields such as `outcome`, `message_id` and `state`). Run it from your own shell: the deck refuses it from an agent's pane.

## Sections that moved to other pages

### The Card actions editor

Moved to [Card Fields and Actions](agent-cards-catalog.md#the-card-actions-editor).

### In the file

Moved to [Card Fields and Actions](agent-cards-catalog.md#in-the-file).
