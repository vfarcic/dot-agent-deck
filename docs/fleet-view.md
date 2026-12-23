# Fleet View

Fleet is a view of the Dashboard in the desktop app of DOT Deck (`dot-agent-deck`) in which your [dispatcher](dispatcher-mode.md) shows its picture of the work it runs and of what needs you, and you act on it in place: press its buttons, pick its choices, or send it a message. Start the app with `DOT_AGENT_DECK_EXPERIMENTAL=1`, then choose **Fleet** in the Dashboard's **Table | Cards | Fleet** switch.

Instead of opening each agent to read what it did or answer its question, you get one page the dispatcher designs for what is happening now (a release train, bugs in flight, a long plan), with a button wherever something waits on you and a box to talk to it. Fleet is in the desktop app only and is **experimental**; see [In the TUI](#in-the-tui) for the TUI.

## Turn it on

Start the desktop app with `DOT_AGENT_DECK_EXPERIMENTAL=1` in its environment, or with `DOT_AGENT_DECK_FEATURES_CONFIG=/full/path/to/.dot-agent-deck.toml` pointing at a file that holds:

```toml
[features]
experimental = true
```

The app reads the flag when it starts, so restart it after a change ([Configuration → Turn on experimental features](configuration.md#turn-on-experimental-features)). The Dashboard's top bar then has a **Table | Cards | Fleet** switch. A daemon without Fleet offers no Fleet view.

## What you see

For each dispatcher on the daemon you see its view, one below the other. Above each view the deck (not the dispatcher) writes a line with:

- **Who composed it**: the dispatcher's name and status.
- **When**: the time the deck received this view, and how long ago, such as `2m ago`, kept current while you look.
- **Update requested**, with a time: the deck asked for a fresh view then, and what you see is still the last one. It goes when the fresh view arrives. With no view yet it reads **view requested**.
- **Not answering**, in amber, when the dispatcher has not sent a view within 5 minutes of being asked.
- **Refresh**, which asks the dispatcher for a fresh view now.

Everything inside the view is the dispatcher's choice: what it shows, how it lays it out, and which buttons it offers. Below each view the deck keeps the [Message the dispatcher](#message-the-dispatcher) box, with the dispatcher's latest replies above it. Under a [page](#a-page-designed-for-the-situation), the progress of your press sits with it, and both stay at the bottom of the window while the page scrolls. Below the views, the deck lists the agents that belong to no dispatcher, as in the Table view. A daemon with no dispatcher shows only that list; [start a dispatcher pane](dispatcher-mode.md#start-a-dispatcher-pane) to get a view.

## A page designed for the situation

A dispatcher usually sends a **page** it designed for what is going on, laid out its own way: a headline, the decisions that wait on you set apart, a queue of pull requests with what to read, a timeline. The deck gives the page the app's colours, so a page that uses them follows the app's light or dark theme.

**A new page updates the one on screen in place.** The dispatcher keeps each part of its page under a stable name and usually sends only the parts that changed. A part that did not change keeps your scroll position, the sections you opened and the button you had focused; a part that changed is drawn anew and outlined for a moment so you see what moved. What you typed in the message box stays.

The page acts through its buttons and links, and nothing else in it runs:

- **A button that sends** shows the exact text it sends when you point at it or tab to it, as a tooltip and in a **Sends to** box laid over the foot of the page, beside the button and never over it. A long text shows whole. When it is longer than the window has room for, the box says so: move the pointer onto it and scroll, or press Page Down and Page Up while the button has focus. Pressing the button sends that text to the dispatcher, the way any [press](#act-on-it) goes.
- **A button the dispatcher marks for review**, which the catalog asks for on anything hard to undo such as a merge or a release, is checked first: pressing it opens a step under the page that reads **The page asks you to check this before it is sent to** the dispatcher, with the exact text, **Send this text** and **Cancel**. Nothing is sent until you press **Send this text**.
- **Buttons that are one decision**, such as Merge and Hold for the same pull request: once you press one, the others are dimmed and send nothing until the dispatcher next updates its view, whatever it changes, or until your press turns out not sent. Buttons that are not grouped stay independent.
- **A button that opens something in the app**: a pull request or issue opens in the app's own browser, and an agent's button opens that agent's pane. It opens only what the deck checked itself; otherwise it opens nothing and says why under the page, such as **Nothing was opened: the deck has not checked** that pull request.
- **A link** opens its web page in your browser, and shows its address the same way before you press it. Only `http` and `https` addresses open; if one does not, the page says why under it. A link to a part of the page scrolls there.

The page can also carry **badges the deck fills in**: a pull request's or issue's number, state and verdict (such as its number, then `open · ready to merge`), or an agent's name and live status. They come from the deck's own checks ([What the deck checks itself](#what-the-deck-checks-itself)), not the dispatcher's words, and stay current without a new page.

A page too large for Fleet to draw (over 128 KiB) shows a note asking the dispatcher for a smaller one; the message box still works. A page written so that it reads as a different page each time it is read shows a note that Fleet does not show it.

**The button you pressed shows how its press is doing** with an icon and a colour the deck draws on it. Point at the button or tab to it and the **Sends to** box says why, above the text it sends. The button carries words only when you need to act:

| The button shows | What it means | What you do |
| --- | --- | --- |
| A turning circle, teal | Sending: the deck has not answered yet, or is typing it | Nothing |
| An hourglass, with a dashed amber edge | Waiting until the dispatcher is idle, an earlier press has gone, a paste has finished, or the deck can check its input box | Nothing, or **Cancel** it under the page |
| A warning triangle and the reason, such as **You have text in its input box**, with an amber edge | Waiting for you: a prompt or dialog in the dispatcher's pane, your text in its input box, a pane the deck can't type into, or a screen it doesn't recognise | Sort it out in the dispatcher's pane, or **Cancel** |
| A warning triangle and **The dispatcher is asking you something in its pane** or **The dispatcher stopped with an error**, with an amber edge | Delivered, and the dispatcher now waits on you, even if it has updated its page since | Answer it, or check its pane |
| A turning gear, teal, and the dispatcher's own line beside the button, such as **Working on …** | Delivered, and the dispatcher is working on it. The gear stays while it works, also after it updates its page | Nothing |
| A check, green | Delivered, and the deck has not seen the dispatcher work on it | Nothing |
| A check in circling arrows and **Finished without an update: press Refresh**, with a grey edge | The dispatcher stopped working without updating its page | Press **Refresh** |
| A cross and **Not sent**, red | Not sent. Point at the button or tab to it to see why | Press again if you still want it |
| A question mark and **Not confirmed**, with an amber edge | The deck's answer was lost, or the deck couldn't confirm that the dispatcher took it, so it may have reached the dispatcher | See [When a press is not confirmed](#when-a-press-is-not-confirmed) |

The gear and the warning last until the dispatcher next stops. Then the press is done: if the dispatcher updated its page, the mark goes and its own line beside the button says how it went, and later work by the dispatcher does not mark that button again. A not-sent button's mark goes with the next page, whether or not you have Fleet open. When a new page is the reason the press was not sent, that page shows the mark, and the page after it clears it; with an older daemon, the new page may clear the mark at once. If your system asks for reduced motion, the icons pulse slowly instead of turning.

Under the page, the deck keeps the full record with the exact text that went out: **Sending** at once, then the stages in [How a press reaches the dispatcher](#how-a-press-reaches-the-dispatcher) (**Waiting** and why, **Delivered**), or **Not confirmed** with **Check again**, **Press again** and **I checked, clear this** ([When a press is not confirmed](#when-a-press-is-not-confirmed)). Checking or clearing sends nothing.

Each press keeps its own line when you press another button or a new page arrives: one still waiting with its **Cancel** for as long as it can be cancelled, one not sent with the reason until you close the line with its **×**, and one not confirmed until it is settled or you choose **I checked, clear this**. A press refused before anything was sent says so there.

**Pressing the same button again sends nothing while its first press is unsettled** (sending, waiting, or not confirmed). The page says **Nothing was sent**, where the first press is, and what makes the button work again ([The same text is not sent twice](#the-same-text-is-not-sent-twice)).

**If the page changes just as you press**, what happens depends on which page your press landed on, and the deck says so under the page:

- **On the old page**: the press is sent only if the new page still has the same choice: a button with the same text, for the same decision where the dispatcher names one. Otherwise you see **Nothing was sent: the page changed before your press** went out. A page that does not name its decisions is compared by the text alone, so a button that says only **Yes** can be taken for the new page's **Yes**: after a page changes as you press, check the text under the page.
- **On the new page, on a button it just added, changed or moved**: for half a second after the page appears such a button sends nothing, so a press you meant for what was there before does not send the button that took its place. You see **Nothing was sent: the page changed just before your press**. A button that stayed as and where it was works at once, and so does every button of the page you open Fleet on. That includes a button the whole page carried down because something above it in the Fleet view grew, so look before you press right after the view changes. When the app's theme changes, the page takes the new colours in place, and what you had opened, typed or focused in it stays. The page may lay itself out differently in the new theme, so all its buttons wait the same half second. A page can also lay itself out differently when your system switches between light and dark or changes its motion, contrast or colour settings; when the page sees such a change, its buttons wait the same half second. A button that names no decision and keeps its text and its place does not count as changed, even if the question beside it is now another one, so check the text before you press a button that says only **Yes**.
- **While the step that asks you to check a text is open**: any update of the dispatcher's view closes the step, even one with the same page, and you see **Nothing was sent: the dispatcher updated its view while you were checking** that text.

Each time, read the page, then choose again. A press that was not sent holds no button. If the new view has no page, or one too large to draw, the deck says that instead.

The dispatcher answers a press in the part of the page it concerns: at once it writes a short line such as **Working on …** beside the button, and keeps it current until it is done.

A dispatcher can also build its view from the deck's own parts instead (items, cards, choices, charts), described in the sections below.

## What the deck checks itself

A pull request, issue or agent named in a view is drawn from the deck's own checks, not the dispatcher's words, and the deck's badge wins where they disagree:

- **A pull request** shows its GitHub title, its labels and one state: merged, closed, draft, conflicts with `main`, CI failing, changes requested, CI running, needs a person (from a label such as `needs-human-eye`), needs review, or ready to merge.
- **An issue** shows its GitHub title, open or closed, and its labels.
- **The default branch's CI** shows whether the newest commit's checks pass, fail or run, labelled such as `main CI`.
- **An agent** shows its live status.

**Click one to open it**: a pull request, an issue or the CI page opens in the app's own browser, as from [Agent Cards](desktop/agent-cards.md#pull-requests-and-issues-on-a-card), and an agent opens its pane. These references open only what the deck checked, never an address the dispatcher wrote. On a [page](#a-page-designed-for-the-situation), the same checks fill its badges and decide what its in-app buttons open; an ordinary link on the page opens in your browser instead. The deck keeps these current until the dispatcher sends a new view or stops. If a deck is too busy to answer, Fleet keeps its last list with a note that it may be out of date.

## Items: one thing that needs you, in one place

A dispatcher usually shows each thing that needs you as an **item**: one pull request, issue, CI run or agent, with its badge and title, the dispatcher's one-line summary, its recommendation, its buttons, and **Details** (closed at first; press to show or hide). A part of a view your app cannot draw reads "This part needs a newer version of the app."; upgrade the app to see it.

## Act on it

Every control sends text to the dispatcher that composed the view, and nothing else: no control runs a command or reaches another agent. A dispatcher offers buttons for answers it can predict (merge it, hold it), choices or checkboxes for picking several things, and a text box for anything else.

- **A button shows exactly the text it sends.** When it includes your picks or typed text, the app shows the finished text first. The deck adds one line of its own. Under a press, it asks the dispatcher to say beside the button what it is working on before it starts, to keep the button until it is done, and then to show the result. Under a message, it asks for a reply and an updated view. The lines for the view on screen are shown in full under the **Message the dispatcher** box, as this version of the app knows them; an older deck may add other ones.
- **A pressed button stays pressed** (a check and a **Pressed** tag) until the dispatcher answers with an updated view, and the other buttons of the same decision (one item, or one card) are disabled, so you cannot send two answers to one decision. If no updated view comes, press **Refresh**.
- **A press acts only on the view you made it in.** If a newer view arrived or the dispatcher restarted, nothing is sent; press again in the view now shown.
- **Not sent** and why: nothing was sent, and the button works again.
- Work going well usually offers no controls.

A text box takes at most 4000 characters. Invisible characters, or ones that change the order text reads in, are refused: the box names the character, the button shows it as a marker such as `⟦U+200B⟧`, and the button stays disabled until you delete it. Emoji and joined scripts work, though the flags of England, Scotland and Wales are refused. A button never starts with `/`, `!` or `#`, so typing one of those first in a field the button starts with disables it; start with a word.

### When a press is not confirmed

If the deck took a press but its answer was lost, the button says **not confirmed**: it may have been sent, and its decision stays disabled. It shows as sent if Fleet then sees it.

- **Check again** asks the deck whether it took the press, and sends nothing (**Not checked** if the deck could not be asked). If the deck says the press failed or was cancelled, you see **Not sent** and the button works again. If it took the press but cannot show how it ended, the press stays **not confirmed**, with **I checked, clear this**.
- **Press again** appears when the deck cannot say (it remembers a press for about ten minutes, or it restarted). It sends the text as a new press, which the dispatcher may get twice: check its pane first.
- **I checked, clear this** removes the warning without sending anything, and the button works again.

A press the deck did take can read **not confirmed** too, such as **Typed, not confirmed — check its pane**. Its line has **I checked, clear this** as well.

#### The same text is not sent twice

While a press may still arrive, its button sends nothing more. If the dispatcher's next view has another button that sends the same text, in place of the one you pressed, that button sends nothing either, and says why. Buttons that send another text work as usual. The button works again when the press is settled, which you can bring about like this:

| The first press | What makes the button work again |
| --- | --- |
| Still waiting for the deck's answer | The answer, or **Check again** once the press reads not confirmed |
| Waiting to be typed or sent as your message | **Cancel** on its line, or its delivery |
| Queued in the dispatcher's inbox, or being typed | Its delivery, or the dispatcher stopping: the deck can no longer take it back |
| Not confirmed | **Check again** where it is offered; otherwise look at the dispatcher's pane, then **I checked, clear this** |

**After you restart the app**, a press the deck still lists holds its buttons as before. One you had cleared shows again while the deck still lists it; clear it again. The app does not remember a press whose answer was lost before the restart, so nothing warns you about that one: check the dispatcher's pane before you press its button again.

#### When the dispatcher stops first

If the dispatcher stops (the deck restarted, another agent took its pane, or you closed it) before a press or message is known to be delivered or not sent, you get one warning for it: **Not confirmed: the dispatcher stopped before this press was confirmed, so it may or may not have got it.** Check what the dispatcher did. If nothing happened, **Press again** (**Send again** for a message) sends it to the dispatcher now in that pane; a dispatcher that came back with its conversation may then get it twice. The new dispatcher's own buttons are not held. The **×** removes the warning and sends nothing. A press or message you had already cleared gets no warning.

### How a press reaches the dispatcher

A press, and a message from the **Message the dispatcher** box, reach the dispatcher as your own input, so it and its permission checks treat it as your request. The line under the button says which way it went:

| Dispatcher | How a press reaches it | The line says |
| --- | --- | --- |
| Claude Code, Codex, Antigravity | Typed into its input box and submitted, once it is idle and the box is empty. | **typed into its input box** |
| OpenCode, Pi | Sent as your message through the deck's integration, once idle; its input box is left alone, and a leading `/` does not run a command. If the integration is from an earlier deck release or not connected yet, presses go to its inbox and the line says so: restart the dispatcher from the deck (for OpenCode, run `dot-agent-deck hooks install --agent opencode` first if needed). | **sent as your message** |
| Devin | Sent to its inbox; Devin reads it when it next takes its messages. | **sent to its inbox** |
| An agent the deck can't identify, such as one behind a launcher script | Sent to its inbox. Declare `agent = "claude"` (or another) in the role ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)). | **sent to its inbox** |
| Claude Code started with `--ax-screen-reader` | Sent to its inbox; start it without that option to have presses typed. | **sent to its inbox** |

A press then reads:

- **Waiting** and why, with **Cancel**: the dispatcher is busy, is at a prompt or dialog in its pane, has your text in its input box (submit or clear it; a grey suggested prompt does not count), a paste has not finished, the deck can't check yet that its input box is empty, or an earlier press is ahead. Presses go in one per turn, in order. **Cancel** takes a press off the queue until the deck starts typing it.
- **Sent to its inbox** when the deck still couldn't check that the dispatcher's input box was empty after two minutes: the press goes to the dispatcher's inbox instead of being typed, and the dispatcher gets it when it next takes its messages. For a moment it reads **Sending to the dispatcher's inbox…**, and **Cancel** no longer takes it back. In the rare case the deck can't tell whether the inbox took it, it reads **Not confirmed: the deck couldn't check that its input box was empty, so it tried to send this to the dispatcher's inbox instead, and it may have reached it. Check its inbox before you send it again.**
- **Typing into its input box…** or **Handed to the dispatcher…**, then **Delivered**.
- **Typed, not confirmed — check its pane**, or on OpenCode and Pi **Not confirmed: it may have reached the dispatcher. Check its pane before you send it again.** The deck does not send it again by itself.
- **Not sent** and why: the dispatcher exited or was replaced, sent a newer view first, did not take it, or the text was left in its input box (submit or delete it there).

A press sent to the inbox reads **queued in the dispatcher's inbox**, **delivered**, **delivery uncertain** or **not delivered**.

## Message the dispatcher

Under each view, the deck draws a **Message the dispatcher** box and **Send**, there even before the first view, each writing to its own dispatcher only. Use it for anything the controls do not offer:

- **An instruction**, such as "start the next issue" or "close 2523, it is a duplicate".
- **What the view should show**, such as "put each pull request on its own" or "leave out Renovate's issues". The dispatcher sends a new view; if only the app can do it, the dispatcher says so and offers to file an issue.

**Enter** sends, as **Send** does; **Shift+Enter** adds a line (the box says so under it). **Send** sends exactly what you typed (at most 4000 characters) as your own message, the way a press goes, plus the line asking for a reply and an updated page. The box clears, and a line under it says when it was sent and how it went, such as **Sent 14:05 · typed into its input box · Delivered: Start the next issue**, or **Waiting** with **Cancel**. When a message does not get through:

- **Not sent** and why: the box keeps your text (or offers **Restore message** if you typed something new). Nothing is sent to a dispatcher restarted since its view was drawn.
- **Not confirmed**: **Check again** asks the deck and sends nothing; **Send again** sends a new message the dispatcher may get twice; **I checked, clear this** clears the warning.

**The dispatcher's replies** appear above the box, each with its time, oldest first and the newest last, up to its latest five. A dispatcher posts a reply when it answers your message, and usually also updates the parts of its page your message changed.

## What it costs

Nothing for your agents unless you open Fleet: no agent is asked anything, and no tokens are spent, while Fleet is closed. The deck only keeps checking the pull requests, issues and CI that a dispatcher's latest view names.

When you open Fleet, the last view shows at once with its age, and the deck asks the dispatcher for a fresh one, telling it which version you see and how old that is. Until the fresh one arrives, the line above the view says **update requested**. A view less than a minute old is not asked for again, and neither is one already asked for: opening Fleet several times, or in several windows, sends one request. A dispatcher in the middle of something answers when it can.

A dispatcher is told not to update its view while nobody has asked for it: it sends one only when the deck asks, or in answer to your press or message. It is told to say anything urgent in its own conversation, not in a view you may not have open.

For a page it sent before, the deck asks the dispatcher to **catch up**: read its page and update only the parts that changed, which is quicker than a new page. A page whose parts have no names the deck can update one at a time is asked for whole instead, and so are presses on it and your messages to its dispatcher. **Refresh** asks it for a whole new view instead. Either takes the dispatcher a turn, so it can take a while. A dispatcher silent for 5 minutes is marked **not answering**; its view and controls stay usable, and presses wait. Views are kept only while the daemon runs.

## How a dispatcher composes its view

You do not have to tell it how: each request the deck sends names the two commands it runs in its own pane:

```bash
dot-agent-deck fleet catalog --catalog-version 3
dot-agent-deck fleet send --file view.json
```

`fleet catalog` prints the components a view can use, for the catalog version your app draws (without `--catalog-version`, version 1). Version 3 adds the page a dispatcher designs in HTML, and the request asks for a page by default; an older app asks for version 2 and gets a view built from the deck's parts. `dot-agent-deck fleet send` sends the view, from a file or from standard input with `--file -`, and refuses one that uses anything outside the catalog, with the reasons. If a view keeps failing for nesting too deeply, ask the dispatcher for a flatter one.

To keep a page current, the catalog tells the dispatcher to use three more commands, all run in its own pane:

- `dot-agent-deck fleet get` prints the page the deck holds for it and its revision.
- `dot-agent-deck fleet send --sections <file>` sends only the parts that changed, each replacing the part of the page with the same name; one the page does not have is refused and named.
- `dot-agent-deck fleet send --reply "<text>"` posts a reply that appears above your **Message the dispatcher** box.

These need a daemon from the same release; an older one refuses them with exit code `2`, and the dispatcher can still send a whole page with `--file`.

| `fleet send` exits with | Meaning |
| --- | --- |
| `0` | Accepted: `Fleet view accepted (revision N)` (a reply: `Reply posted beside your fleet view.`). |
| `1` | Refused, with reasons, or sent from a pane that is not a dispatcher. |
| `2` | The daemon has no Fleet, or (for `--sections`, `--reply` and `fleet get`) is from an earlier release. |
| `3` | No daemon is running for this pane. |

Which dispatchers compose a view:

- **Claude Code, Codex, OpenCode, Pi and Devin** compose a view on request and act on what you press; catching up, section updates and replies are `dot-agent-deck` commands like `fleet send`, so each of them can use them wherever it can run `fleet send`.
- **Devin** takes the request, and each press and message, only when you ask it in its pane to run `dot-agent-deck inbox fetch` ([Which agents wake for messages](orchestration-delivery.md#which-agents-wake-for-messages)).
- **Codex** in its `workspace-write` sandbox needs network access for `fleet send`: start it with `-c "sandbox_workspace_write.network_access=true"` ([Codex as a role or worker](troubleshooting-agents.md#codex-as-a-role-or-worker-allow-sandbox-network-access)).
- **Antigravity** takes the request too, but has not been checked composing a view.
- An agent whose own sandbox stops it running `dot-agent-deck` cannot send a view.

### Tell dispatchers in this repository what to show

Put guidance for every dispatcher's views in the repository's `.dot-agent-deck.toml`, in a `[fleet_view]` table with a `guidance` key, **after every top-level key**, at the end of the file:

```toml
[fleet_view]
guidance = """
For each issue the view shows, say whether it is ready to start and, if not, why.
Show each pull request's next step as a button.
Leave out issues a bot opened, such as Renovate's Dependency Dashboard.
"""
```

`fleet catalog` prints it under **Guidance for this repository**, from the `.dot-agent-deck.toml` in the folder the dispatcher runs it in. The catalog's own rules still win, and text past 8000 characters is cut ([Configuration](configuration.md#tell-dispatchers-what-to-show-in-fleet)).

## In the TUI

The TUI has no Fleet view. Open the dispatcher's pane and ask it what its units did and what needs you; it answers in its own words, and you reply by typing.
