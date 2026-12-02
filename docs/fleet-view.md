# Fleet View

Fleet is a view of the desktop app's Dashboard in which your [dispatcher](dispatcher-mode.md) shows you its picture of the work it is running and of what needs you, and you act on it in place. A dispatcher with many units, some of them whole orchestrations, would otherwise have you open each agent in turn to read what it did, answer its question or approve its next step. In Fleet the dispatcher puts all of that on one page: an overview you can take in quickly, with pictures where they say it faster than words (a board, a chart, chips, progress, a timeline), and a control wherever something waits on you.

Fleet is in the desktop app only, and is **experimental**: it is hidden until you turn the experimental flag on. The TUI has no Fleet view yet; see [In the TUI](#in-the-tui).

## Turn it on

Fleet is shown when the desktop app's experimental flag is on. Start the app with `DOT_AGENT_DECK_EXPERIMENTAL=1` in its environment, or point it at a `.dot-agent-deck.toml` that holds:

```toml
[features]
experimental = true
```

with `DOT_AGENT_DECK_FEATURES_CONFIG=/full/path/to/.dot-agent-deck.toml`. The app reads the flag once, when it starts, so restart it after changing either. [Configuration → Turn on experimental features](configuration.md#turn-on-experimental-features) covers the flag and the variables.

The Dashboard's top bar then has a **Table | Cards | Fleet** switch. A daemon from a release without Fleet offers no Fleet view; its agents stay in Table and Cards as before.

## What you see

Choose **Fleet** in the switch. For each dispatcher on the daemon you see its view, one below the other when there are two or more. Each view has, above it, a line the deck writes, not the dispatcher:

- **Who composed it**: the dispatcher's name and its status.
- **When**: the time the deck received the view you are looking at.
- **Asked at**: the time the deck last asked the dispatcher for a fresh view, while that request is unanswered.
- **Not answering**, in amber, when the dispatcher was asked and has not sent a view within 5 minutes.
- **Refresh**, which asks the dispatcher for a fresh view now.

Under that line is the dispatcher's view, drawn with the app's own components. Everything inside it is the dispatcher's choice: what it shows, how it groups it, and which controls it offers. The view need not be organised by agent; it covers whatever the dispatcher can see and do, including work it does itself.

Below the views, the deck lists the agents that belong to no dispatcher, with the same rows as the Table view: an agent you started on its own, and every role of an orchestration you started yourself. The deck draws that list, not the dispatcher. On a daemon with no dispatcher, Fleet shows only that list, with a line saying that nothing composes a view there. To get a view, [start a dispatcher pane](dispatcher-mode.md#start-a-dispatcher-pane).

## What the deck checks itself

A pull request, an issue or an agent that the dispatcher names in its view is drawn from the deck's own checks, not from the dispatcher's words. Where the two disagree, the deck's badge is the one you see, and the dispatcher's words are left as it wrote them.

- **A pull request** shows its title as GitHub has it, its state and the deck's word for it: merged, closed, draft, conflicts with `main`, CI failing, changes requested, CI running, needs a person, needs review, or ready to merge. "Needs a person" comes from a label such as `needs-human-eye`, and the pull request's labels are shown with it.
- **An issue** shows its title as GitHub has it, whether it is open or closed, and its labels.
- **A reference drawn as a small badge** still shows the title next to it, cut to one short line; hover over it, or let a screen reader read it, for the whole title.
- **The default branch's CI** shows whether the checks on the newest commit of the repository's default branch are passing, failing or running, labelled with that branch's name, such as `main CI` or `trunk CI`.
- **An agent** shows its live status, as in the Table view.

**Click one to open it.** Once the deck has checked it, a pull request or an issue opens in the app's own browser, as it does from [Agent Cards](desktop/agent-cards.md#pull-requests-and-issues-on-a-card), and an issue number that GitHub answers with a pull request opens that pull request; the default branch's CI opens the page of that newest commit, with its checks, in the same browser, titled with the branch's name; and an agent opens its pane. Hover over one to see what it opens. The app opens only what the deck checked, never an address the dispatcher wrote, so a reference still being checked, or one the deck could not check, opens nothing.

The deck keeps these current from the time a dispatcher's view arrives until the dispatcher sends a new one or stops, with the same checks [Agent Cards](desktop/agent-cards.md#pull-requests-and-issues-on-a-card) uses.

If a deck is too busy to answer when Fleet updates, Fleet keeps showing what that deck last listed, with a note above it that it may be out of date, until the deck answers again. A deck that disconnects, or whose daemon no longer offers Fleet, leaves Fleet.

## Items: one thing that needs you, in one place

A dispatcher usually shows each thing that needs you as an **item**: one pull request, issue, CI run or agent, with everything about it together.

- **What it is about**: the pull request, issue, default branch's CI or agent, with the deck's own badge and title, which you can click to open.
- **Why it is here**: the dispatcher's one-line summary.
- **What it recommends**: the dispatcher's recommendation, when it has one.
- **Its buttons**: the next actions the dispatcher offers, shown on the item beside its summary and what it is about.
- **Details**: anything more the dispatcher has to say, such as a unit's progress or a timeline. Details are closed at first; press **Details** to show them, and again to hide them. Voice acts only on what is shown: a button, choice, reference or item inside closed details is not pressed, changed or opened by voice, and the app asks you to open those details first. Fleet remembers which items you opened while the view stays the same.

When the deck asks a dispatcher for a view, it asks for the components your app can draw, so you see items only from a deck and an app that both have them. When copies of the app of different versions ask one dispatcher for a view before it has answered, the deck asks for a view the older one can draw. If a view ever holds a part your app cannot draw, that part reads "This part needs a newer version of the app." and the rest of the view is drawn as usual; upgrade the app to see it.

## Act on it

Every control in a view sends text to the dispatcher that composed it, and nothing else: no control runs a command, and none reaches another agent. The dispatcher picks the control that fits each decision: a button for an answer it can predict (merge it, hold it), choices or checkboxes when you can pick several things, and a text box for anything it cannot predict.

**A button shows exactly the text it sends.** Its label is the text. When it includes what you picked in the view's choices or typed in its text box, the app shows the finished text before it goes. After you press it, the text that was sent, when, how it reached the dispatcher and where it is now appear under the row of buttons, so the buttons beside it do not move ([How a press reaches the dispatcher](#how-a-press-reaches-the-dispatcher)). A press acts only on the view you made it in: if the dispatcher has sent a newer view or was restarted in the meantime, nothing is sent and the button says so; press again in the view now shown.

**A pressed button stays pressed until the dispatcher answers with an updated view.** It shows a check and a **Pressed** tag on its border, which leave it the same size so the buttons beside it stay where they are, and it cannot be pressed again. The other buttons of the same decision are faded with a dashed border and disabled: the other buttons of the same item, or the other buttons of the same card when the view does not use items. An item's decision is the buttons beside its summary; a button in its **Details** is a decision of its own, or part of the card or item it sits in there, so pressing it leaves the item's own buttons usable, and the other way round. An item or card inside another one is a decision of its own: pressing a button in it holds only that item's or card's buttons, and pressing one of the outer card's own buttons holds only those. The other buttons are held from the moment you press, while the press is still on its way to the deck, so you cannot send two buttons of one decision at once; if the press is **Not sent** or you cancel it, they work again. If the press is **not confirmed** (below), they stay held, because it may have been sent, until Fleet shows whether it was. Pressing **Merge** on one pull request's item therefore holds that item's **Hold** too, while the buttons of every other item stay usable. The text a press sends ends with a line asking the dispatcher to send an updated view once it has acted, and when that view arrives its buttons are enabled again. If it does not come, press **Refresh**. A button whose press was **Not sent** is not held: press it again. It stays usable, and keeps its **Not sent** line, after newer deliveries push the press out of the dispatcher's recent list. A press, by mouse or by voice, of a button that is held sends nothing and says why.

If the deck is too busy to take a press within a few seconds, nothing is sent and the button says so; press it again. If it refuses a press for any other reason, the button says **Not sent** and why. While a press waits for its answer, its button is disabled, so a second click cannot send the text twice.

If the deck took a press but its answer did not arrive, because it did not answer in time or the connection broke, the button says the press is **not confirmed**: it may have been sent. The button, and the other buttons of its decision, then stay disabled for that view, so you cannot send the text twice by accident or send a contradicting choice, and they stay that way if you leave the Dashboard and come back. If the press was sent, it shows under the button as sent as soon as Fleet updates, and the message goes; the button then counts as pressed, like any press the deck took, and stays held with the other buttons of its decision until the dispatcher sends an updated view. Beside the message, with no time limit:

- **Check again** shows the text of the press that was not confirmed, with the choices and typed text you had then, even if you have changed them since, and asks the deck whether it took that same press. It only asks: it sends nothing, whatever the answer. If the deck took the press, the warning goes and the press shows as sent. If the deck could not be asked, for example because it did not answer in time, the button says **Not checked** and why, and the press stays not confirmed; press **Check again** later.
- When the deck cannot say whether it took the press, because it has no record of it (it remembers a press for about ten minutes), it restarted since, or its daemon is from an earlier release that cannot be asked, the warning says so and offers **Press again** in place of **Check again**. **Press again** sends the same text, with the choices and typed text you had then, as a new press, so the dispatcher may get it twice: check the dispatcher's pane first. Saying the button's text by voice does the same.
- **I checked, clear this** appears as well when the deck cannot answer for the press, such as a press a daemon from an earlier release took, or one the deck has no record of. It sends nothing: once you have checked the dispatcher's pane, it removes the message and the button works again, unless Fleet has meanwhile shown a press of it as sent, which keeps it pressed until the dispatcher's next view.

A newer view from the dispatcher starts with its buttons enabled. When a press is refused, its **Not sent** line stays under the button until you press that button again, with the mouse or by voice.

### How a press reaches the dispatcher

A press, and a message from the **Message the dispatcher** box, reach a dispatcher on Claude Code, Codex, Antigravity, OpenCode or Pi as your own input, the way your typing does: the dispatcher receives an ordinary turn from you, so it treats what you pressed as your request, and so do its permission checks. Nothing is to be set up in the agent for that. How the deck delivers it depends on the dispatcher's agent, and the line under the button says which way it went:

| Dispatcher | How a press reaches it | The line says |
| --- | --- | --- |
| Claude Code, Codex, Antigravity | Typed into its input box and submitted, once the dispatcher is idle and its input box is empty. | **typed into its input box** |
| OpenCode, Pi | Sent as your own message through the deck's integration, once the dispatcher is idle. Its input box is left as it is. A press that starts with `/` arrives as text: it does not run one of the agent's commands. If the dispatcher was started with the deck's OpenCode plugin or Pi extension from an earlier release, for example before you upgraded the deck, presses go to its inbox instead, and the line says **sent to its inbox**, that the dispatcher was started with an integration from an earlier release, and how to update it. To update the integration, restart the dispatcher from the deck; for OpenCode, run `dot-agent-deck hooks install --agent opencode` first if its presses still go to its inbox after the restart. While the integration has not connected to the deck, such as just after the dispatcher started, presses go to its inbox too, and the line says the integration is not connected. | **sent as your message** |
| Devin | Sent to its inbox, as before: the deck has no way to see whether Devin's input box is empty, so it does not type into it. Devin reads it when it next takes its messages. | **sent to its inbox**, and that the deck can't see whether its input box is empty |
| An agent the deck can't identify, such as one started through a launcher script whose role doesn't declare its agent | Sent to its inbox, since the deck does not know which agent's screen it is reading. Declare it in the role, such as `agent = "claude"` ([Declaring the agent behind a launcher command](orchestration.md#declaring-the-agent-behind-a-launcher-command)), and its own row above applies. | **sent to its inbox**, and that the deck can't see whether its input box is empty |
| Claude Code started with `--ax-screen-reader` | That mode draws a screen the deck does not recognise, so it does not type into it: a press made while it starts waits, and once its start-up is over presses go to its inbox. Start it without `--ax-screen-reader` to have them typed. | **sent to its inbox**, and that the deck doesn't recognise its screen |

Under the button, a press then reads:

- **Waiting** and why, with a **Cancel** button. A press made while the dispatcher is working is not lost: it waits its turn and goes in as soon as the reason is gone, one press per turn of the dispatcher, in the order you made them. When what went in starts no turn, such as Claude Code's `/cost`, the next press goes in about ten seconds later. The deck tells that apart from a running turn by the dispatcher's own report that it is busy, so if that report comes more than about ten seconds late, or is lost, while the dispatcher is working, the next press can go into that running turn. The reasons:
  - *the dispatcher is busy*: it is sent when the dispatcher is idle.
  - *the dispatcher is at a prompt or a dialog in its pane*: answer it there.
  - *you have text in its input box*: submit or clear what you typed in the dispatcher's pane, and the press goes in. The deck never types a press into something you are writing. A next prompt that Claude Code suggests in grey in an empty input box is not your text: the deck checks the box, and when the check finds it empty, the deck types the press in place of the suggestion. When the deck can't check that dispatcher's box, the press waits for as long as the suggestion shows.
  - *the deck can't check that its input box is empty*: something was typed into the box and the deck has no way to see whether it is empty again. Submit what is there in the dispatcher's pane.
  - *a paste into its pane has not finished*.
  - *the deck can't type into the dispatcher right now*: check its pane.
  - *the deck doesn't recognise its screen yet*: the dispatcher is still starting.
  - *behind an earlier press to the dispatcher*.
- **Cancel** takes a waiting press off the queue: nothing of it is sent, it reads **Cancelled: nothing was sent**, and its button works again. Once the deck has started typing a press, it can no longer be cancelled.
- **Typing into its input box…**, or **Handed to the dispatcher…** for OpenCode and Pi, while it goes in. Keys you type in the dispatcher's pane once the deck has typed the press wait until the deck has submitted it, and then go in as your own separate turn; if the deck could not submit it (*the text was left in its input box*, below), they go in after its text.
- **Delivered** once the dispatcher took it as your turn.
- **Typed, not confirmed — check its pane** when the deck typed and submitted it but saw no sign that the dispatcher took it. The deck does not type it again; look at the dispatcher's pane.
- **Not confirmed: it may have reached the dispatcher. Check its pane before you send it again.** on OpenCode and Pi, when the press was handed over but the deck cannot tell whether it started the dispatcher's turn. On Pi this happens when anything else is on its way to the dispatcher while the press is: text you type in its pane, a message from another extension, or another deck message, such as an orchestrator's task or another press. Pi does not tell the deck which submission started a turn, so in a busy session Pi presses read **Not confirmed** more often. A press made after the deck's Pi extension is updated in a running Pi, before the dispatcher has finished a turn since, reads it too, since the deck cannot tell what was on its way during the update. The deck never sends such a press again on its own: look at the dispatcher's pane, and press it again yourself if the pane shows it did not get it.
- **Not sent** and why, and the button works again:
  - *the dispatcher exited or was replaced before it was sent*: a waiting press is never typed into another agent that took the pane.
  - *the dispatcher sent a newer view first*: a press acts only on the view you made it in. Press again in the new view if you still want it.
  - *the dispatcher did not take it*.
  - *the text was left in its input box*: the deck typed it and could not submit it. Check the dispatcher's pane, and submit or delete it there.
  - *the deck doesn't recognise its screen, so it typed nothing*: press again, and it goes to the dispatcher's inbox.

A press that went to the dispatcher's inbox reads **queued in the dispatcher's inbox**, **delivered**, **delivery uncertain** or **not delivered**, as with a daemon from an earlier release, which takes every press into the dispatcher's inbox.

The deck types exactly the text the button shows, followed by one line asking the dispatcher to send an updated view once it has acted. That line is shown under each dispatcher's **Message the dispatcher** box, so nothing the deck types is hidden from you. A button never starts with `/`, `!` or `#`: typed into an input box, those run a command, so the deck refuses a view that has such a button. Presses still waiting when the deck's daemon restarts are dropped and never typed later. Fleet only knows what it last saw waiting, though, and a press may have been typed between then and the restart, so each press it last saw waiting reads, under its dispatcher, **Not confirmed: the deck restarted after this press was last seen waiting**, with its text: it may or may not have reached the dispatcher. Check the dispatcher's pane before you press it again. When the view now shown has a button with exactly that text, the warning offers **Press again**, which presses that button as a new press, so the dispatcher may get it twice; the warning goes once the press is sent. Its dismiss button clears the warning and sends nothing.

Some characters you cannot see, or that change the order text reads in, can be refused rather than sent hidden. If you paste one into a text box, the box says which character it is, the button's text shows it as a marker such as `⟦U+200B⟧`, and the buttons that use that text stay disabled. Delete the marked character, or retype that part of the text, and the button works again. A text box takes at most 4000 characters, and a one-line box no line break.

Emoji and joined writing work: family and flag emoji such as 👨‍👩‍👧‍👦 and 🏳️‍🌈, keycaps such as 1️⃣, country flags such as 🇬🇧, and Persian or Indic words such as می‌خواهم. Text and timeline entries draw them as they are. In a button's text, and in the text shown as sent, the invisible joining and style characters inside them appear as markers such as `⟦U+200D⟧`, with a note under the button, because a button shows every character it sends; the button still works and sends the text exactly. The flags of England, Scotland and Wales are the exception: they are spelled with invisible characters, so they are refused.

A dispatcher's view that holds a refused character, or that nests its parts very deeply, is refused, and Fleet keeps showing the dispatcher's last view, if it sent one. The dispatcher is told why and can send a corrected one; if a view keeps failing because it is too deep, ask the dispatcher for a flatter one. If a deck ever lists a view the app itself cannot accept, for example from a daemon of another version, Fleet shows "The deck could not draw this dispatcher's view" with the reason in place of the view; press **Refresh** to ask the dispatcher for a new one, or upgrade the daemon.

Work that is going well usually offers no controls, since nothing waits on you there.

## Message the dispatcher

Under each dispatcher's view, the deck draws a **Message the dispatcher** box and a **Send** button. The dispatcher does not compose them, so they are there even before its first view, and with two or more dispatchers each view has its own, which writes to that dispatcher only. Use it for anything the view's own controls do not offer:

- **An instruction**, such as "start the next issue" or "close #2523, it is a duplicate".
- **What the view should show**, such as "put each pull request on its own" or "leave out Renovate's issues". The dispatcher sends a new view that does it. If what you ask for is something only the app can change, it says so and offers to file an issue for it.

**Send** sends exactly what you typed, to that dispatcher only, as your own message: it reaches the dispatcher the way a press does ([How a press reaches the dispatcher](#how-a-press-reaches-the-dispatcher)), typed into its input box as you typed it, whatever it starts with, or sent as your message on OpenCode and Pi. The deck adds the line asking the dispatcher to send an updated view once it has acted, shown under the box. After a send, the box is cleared and is ready for another message straight away, and a line under it says when the message was sent, how it went, where it is now and what it said, such as **Sent 14:05 · typed into its input box · Delivered: Start the next issue**, or **Waiting** and why with a **Cancel** while the dispatcher is busy. That line stays until the dispatcher's next view arrives, also when you leave Fleet and come back. A message still waiting keeps its line and its **Cancel** until it is typed or cancelled, also after you send another message and after the dispatcher sends a newer view. A message last seen waiting before the deck's daemon restarted reads **Not confirmed: the deck restarted after this message was last seen waiting**, with its text: it may or may not have reached the dispatcher, so check the dispatcher's pane first. **Send again** sends it as a new message, which the dispatcher may then get twice; the dismiss button clears the warning and sends nothing. What you typed, a **Not confirmed** warning and a message waiting behind **Restore message** stay too when you leave the Dashboard and come back, and a message that turns out not delivered while you are away comes back, or is offered by **Restore message**, when you return.

If a message cannot be sent, the box keeps what you typed and says **Not sent** and why; fix it and press **Send** again. If the dispatcher, or the daemon it runs under, was restarted since its view was drawn, nothing is sent: the message would otherwise reach the new dispatcher, which may be working on something else. After a daemon restart, what you had typed for the old dispatcher, and a message waiting behind **Restore message**, are not shown under the new one. When a message the deck took is then not delivered, for example because the dispatcher closed first, the line under the box says **Not sent** and why, and the message comes back into the box. If you have typed something new in the meantime, the box keeps it and shows a **Restore message** button, which puts the message that was not delivered back in its place without sending it. Sending another message while an earlier one is still waiting does not lose the earlier one: if it is not delivered, its **Not sent** line stays under the box beside the newer message's, and it comes back the same way. If the deck took a message but its answer did not arrive, the box keeps what you typed and says **Not confirmed**: it may have been sent, and if it was, it shows under the box as sent once Fleet updates, and the warning goes. **Check again** asks the deck whether it took that same message, and sends nothing; with more than one such message, it asks about the latest one the deck has not already said it cannot account for: if the deck took it, the warning goes; if the deck could not be asked, the box says **Not checked** and why, and the warning stays. When the deck cannot say whether it took the message, because it has no record of it or restarted since, the warning says so, shows the message, and offers **Send again**, which sends it as a new message, so the dispatcher may get it twice. When the app cannot tell whether the deck can answer for it, such as with a daemon from an earlier release, or once the deck could not account for it, the warning offers **I checked, clear this**: once you have checked the dispatcher's pane, it clears that box's **Not confirmed** warnings and sends nothing; what the box holds stays, and the warnings under other dispatchers' boxes stay too. A message takes at most 4000 characters, and the same invisible characters a text box refuses are refused here too. A daemon from a release without messages from Fleet answers that it needs upgrading, and nothing is sent.

## What it costs

Nothing for your agents unless you open Fleet: the deck asks no agent anything, and spends no tokens, while no one has Fleet open. The only work it does without you is checking the pull requests, issues and default branch CI that a dispatcher's latest view names, as described above; a dispatcher that has never sent a view costs no checks at all.

When you open Fleet, the last view shows at once, with its time. The deck asks the dispatcher for a fresh one only when you press **Refresh**, or when the view you would see is more than 10 minutes old. Composing a view takes the dispatcher a turn, in which it may ask its units how they are doing first, so a fresh view can take a while to arrive; it replaces the old one when it does. While the dispatcher is still working on a request, pressing **Refresh** does not ask it again, and Fleet says so under that dispatcher's line. Each dispatcher keeps its own note until a Refresh asks it or you dismiss the note.

A dispatcher that has not answered within 5 minutes is marked **not answering**. Its last view stays, and its controls stay usable: what you press waits, and says why, until the dispatcher can take it. **Refresh** asks it again.

The deck keeps views only while it runs: after the deck's daemon restarts, every dispatcher's view is gone until the next time you open Fleet and the dispatcher answers.

## How a dispatcher composes its view

You do not have to tell the dispatcher how. A dispatcher is told when it starts that the deck may ask it for a fleet view, and each request the deck sends it names the two commands it needs, run in its own pane:

```bash
dot-agent-deck fleet catalog --catalog-version 2
dot-agent-deck fleet send --file view.json
```

`fleet catalog` prints the components a view can use and what each one draws, with an example; it matches the installed version of the deck. The request names the catalog version your app can draw, and `fleet send` refuses a component that version does not have, so the dispatcher composes only what you can see. Without `--catalog-version`, `fleet catalog` prints version 1, the components every release with Fleet draws. `fleet send` sends the view, from a file or from standard input with `--file -`, and checks it first: a view that uses anything outside the catalog is refused with the reasons, so the dispatcher can fix it and send it again.

### Tell dispatchers in this repository what to show

A repository can tell its dispatchers what its views should hold, such as which facts to show for each issue or what to leave out. Put it in the repository's `.dot-agent-deck.toml`, in a `[fleet_view]` table with a `guidance` key, **after every top-level key**, at the end of the file:

```toml
[fleet_view]
guidance = """
For each issue the view shows, say whether it is ready to start and, if not, why.
Show each pull request's next step as a button.
Leave out issues a bot opened, such as Renovate's Dependency Dashboard.
"""
```

`fleet catalog` prints it at the end of the catalog, under **Guidance for this repository**, so a dispatcher that reads the catalog reads it too. It reads `.dot-agent-deck.toml` in the folder the dispatcher runs it from, not a parent folder. `fleet catalog` labels it as the repository's advice about composing the view, not a request from you. Write what to show and how to arrange it; the catalog's own rules still win, and a view that breaks them is still refused. Text past 8000 characters is cut. [Configuration](configuration.md#tell-dispatchers-what-to-show-in-fleet) has the details.

| `fleet send` exits with | Meaning |
| --- | --- |
| `0` | The view was accepted: `Fleet view accepted (revision N)`. |
| `1` | The view was refused, with the reasons printed, or it was sent from a pane that is not a dispatcher. Only a dispatcher composes a fleet view. |
| `2` | The daemon is from a release without Fleet. |
| `3` | No daemon is running for this pane. |

A dispatcher on Claude Code, Codex, OpenCode, Pi or Devin composes a view: the request arrives as a deck message, and composing takes only those two commands. Each of them has been checked composing a view on request and acting on a button you pressed in it, and a Claude Code dispatcher also revising its view after a message from the **Message the dispatcher** box. **A Devin dispatcher** takes the request, the text of each button you press and each message you send it from Fleet only when you ask it in its pane to run `dot-agent-deck inbox fetch`, as with any deck message ([Which agents wake for messages](orchestration.md#which-agents-wake-for-messages)); until you do, Fleet marks it **not answering** after 5 minutes. An Antigravity dispatcher takes the request as a deck message too, but has not yet been checked composing a view. An agent kept by its own sandbox from running `dot-agent-deck` cannot send one, and its Fleet keeps showing the last view it sent, if any. **A Codex dispatcher** in Codex's `workspace-write` sandbox needs network access allowed for `fleet send` to reach the deck: start it with `-c "sandbox_workspace_write.network_access=true"`, as [Codex as a role or worker: allow sandbox network access](troubleshooting.md#codex-as-a-role-or-worker-allow-sandbox-network-access) shows. Without it, `fleet send` cannot reach the deck, and the Fleet view keeps showing the dispatcher's last view, if any.

## By voice

With [voice control](desktop/voice.md) on, on the Dashboard:

| Say | What happens |
| --- | --- |
| "show fleet" or "show the fleet view" | Switches the Dashboard to the Fleet view. |
| "refresh fleet view" | Asks every dispatcher on the Fleet view for a fresh view, as each one's **Refresh** does. It works while the Fleet view is on screen; from Table or Cards nothing is asked and the app says to open Fleet first. |
| "press" and a button's whole text, such as "press hold 2523" | Presses the Fleet view's button with that text, which sends exactly its text to its dispatcher. Say all of it: saying only part of a button's text, such as "merge 2523" for "Merge #2523 and force-push main", sends nothing, and the app reads the whole text back so you can say it. When more than one button matches, nothing is sent and the app says so. When the button's last press is one the deck could not account for, this sends it as a new press, as **Press again** does. |
| "check" and a button's whole text, then "again", such as "check hold 2523 again" | Asks the deck whether it took a press that was not confirmed, as **Check again** does, and sends nothing. "Send hold 2523 again" works too. Say the text that press sent, which **Check again** shows; if you changed a choice since, the button now shows different text, and saying that sends nothing. Saying "press" and the text of such a button sends nothing; the app says the last press may have been sent and what you can do. When no press of that text is waiting to be confirmed, nothing is sent and the app says so. |
| "I checked" and a button's whole text, such as "I checked hold 2523" | Clears a press that was not confirmed, as **I checked, clear this** does, where the warning offers it: nothing is sent and the message goes, and the button can be pressed afresh unless Fleet has shown a press of it as sent, which keeps it pressed until the dispatcher's next view. Say the text that press sent. Where the warning offers only **Check again**, nothing changes and the app says to check it again instead; when no press of that text is waiting to be confirmed, nothing changes and the app says so. |
| "cancel" and a waiting press's whole text, such as "cancel hold 2523" | Cancels a press or a message that is still waiting to be sent, as its **Cancel** does: nothing of it is sent. Say its text as the line under it shows it. When no waiting press has that text, or more than one does, nothing is cancelled and the app says so. |
| "pick" and an option's whole text, such as "pick merge" or "pick alpha and beta" | Picks that option (or, in a choice that takes several, those options) in the Fleet view's choice that offers it. A pick sends nothing: the buttons that use the choice show their new text, and you press one to send it. When no choice offers the option, more than one does, one choice has two options that sound the same (such as "Merge" and "merge"), your words could be one option or several (an option "alpha and beta" in one choice, "alpha" and "beta" in another), or you said only part of one, nothing is picked and the app says so. |
| "unpick" and an option's whole text, such as "unpick gamma" | Takes that option back out of the choice that offers it, including one the dispatcher picked for you. Like a pick it sends nothing, and the same rules apply: nothing changes when the option is not picked, not offered, offered by more than one choice, or sounds like another option of its choice. "Unpick" takes out the options you name, which can leave a choice with nothing picked; when your words are also a choice's label, nothing changes. |
| "tell the dispatcher" and your message, such as "tell the dispatcher start the next issue" | Sends your words, exactly as you said them, to the dispatcher, as the **Message the dispatcher** box's **Send** does. "Message the dispatcher …" works too. With more than one dispatcher on the Fleet view, name the one you mean as its view's header shows it, such as "tell the release dispatcher start the next issue"; it goes to that dispatcher only, even when the dispatchers are on different decks. When you name none, or the name is not a dispatcher on the Fleet view, nothing is sent and the app says so. When more than one dispatcher on the Fleet view shows the name you said, on any daemon, nothing is sent and the app asks you to type the message into the box under the one you mean: naming its daemon as well does not choose it. If the dispatcher you named is restarted, or its daemon is, while the app is working out what you said, nothing is sent and the app says so. |
| "restore my message" | Puts a message the dispatcher did not get back into its box, as **Restore message** does, replacing what you typed since. Nothing is sent: read or correct it, then press **Send**. With more than one dispatcher on the Fleet view, name the one you mean, such as "restore my message to the release dispatcher". When no message is waiting to be restored, or the name is not a dispatcher on the Fleet view, nothing changes and the app says so; when more than one dispatcher shows the name you said, on any daemon, nothing changes and the app asks you to use **Restore message**, or type, in the box under the one you mean. If that dispatcher or its daemon was restarted while the app was working out what you said, nothing changes and the app says so. |
| "check my message again" | Asks the deck whether it took a message that was not confirmed, as **Check again** under the box does, and sends nothing. With more than one dispatcher on the Fleet view, name the one you mean, such as "check my message to the release dispatcher again"; with none named, it checks the one box with such a message. When no box has one, several do and you named none, or the name is not a dispatcher on the Fleet view or is shown by more than one, nothing is sent and the app says so. |
| "I checked, clear the message warning" | Where the warning offers **I checked, clear this**, clears the **Not confirmed** warnings under a **Message the dispatcher** box, as its **I checked, clear this** does: nothing is sent, and the box keeps what it holds. With more than one dispatcher on the Fleet view, name the one you mean, such as "clear the message warning of the release dispatcher"; with none named, it clears the one box that has the warning. When no box has it, several do and you named none, or the name is not a dispatcher on the Fleet view or is shown by more than one, nothing changes and the app says so. |
| "open" and what an item or reference names, such as "open issue 2616", "open pull request 2523", "open main CI", "open" and a title, or "open" and an agent's name | Opens it as clicking it does: the app's browser for a pull request, an issue or the default branch's CI, and the pane for an agent. When nothing on the Fleet view has that name, or more than one thing has, nothing opens and the app says so. |
| "details for" and an item, such as "details for issue 2616" | Shows the item's details, or hides them when they are shown, as its **Details** button does. Name the item by its reference or its summary. It sends nothing. |
| "clear" and a choice's label, such as "clear which", or "clear picks" | Takes everything out of that choice. You name the choice by its label, or say "clear picks" when only one choice on the Fleet view has anything picked. When your words name an option instead of a label, or an option as well, nothing changes; to take one option out, say "unpick". |

Voice compares words, so it does not press a button or pick an option whose text has a symbol that would change the meaning if left unsaid: a math or comparison sign (`−1`, `≠`, `<`, `=`, `+`), a minus or dash next to a number (`-1`), `%`, a currency sign, or an emoji or other symbol (`Ship 🇬🇧`). Saying "set retries 1" never sends "Set retries −1": nothing is sent, and the app reads the whole text back and asks you to use the mouse or keyboard instead. Nor does voice clear a choice by saying a label that holds such a symbol: "clear amount 1" leaves a choice labelled "Amount −1" as it is, though "clear picks" still clears it. Ordinary punctuation such as `#`, a comma or a hyphen inside a word does not matter: "press hold 2523" sends "Hold #2523". A button or option too long for voice to compare whole is never pressed or picked by voice; the app says so and asks you to use the mouse or keyboard.

Text boxes in a view are typed into with the keyboard; voice picks and unpicks choices and presses buttons. A button that is held because another button of its decision was pressed is not pressed by voice either: nothing is sent, and the app says the decision was already pressed, or, while that press is not confirmed, that it may have been sent. Voice also leaves alone what is inside an item's closed details and asks you to open them first.

## In the TUI

The TUI has no Fleet view yet. It follows once Fleet has proved itself in the desktop app. In the TUI, open the dispatcher's pane and ask it what its units did and what needs you; it answers in its own words, and you reply by typing.
