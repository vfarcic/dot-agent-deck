# Brief

Brief is a page an agent composes for you about its work: what it is doing, what it finished and what needs you, with buttons and forms to answer it, and diagrams and charts where they help. In the desktop app of DOT Deck (`dot-agent-deck`), click an agent on the Dashboard and choose **Brief**, beside **Terminal** at the top of its pane.

Every agent running on the deck can have one, not only a [dispatcher](dispatcher-mode.md), and there is nothing to turn on. Brief is in the desktop app only; [In the TUI](#in-the-tui) says what to do in the TUI.

## Open an agent's Brief

1. On the Dashboard, click the agent's row. Its pane opens on **Terminal**.
2. Choose **Brief**: click it, or move to it with the arrow keys and press `Enter` or `Space`.
3. Read the page. If the agent sent one before, it shows at once with its age, and the deck asks the agent for a fresh one. If not, the deck asks for the first one and it shows when it arrives.
4. Choose **Terminal** to go back. The terminal kept running, with its contents, and takes the keyboard again. While Brief is selected, nothing you type reaches the terminal.

Opening another agent starts on its **Terminal** again.

## What you see

Above the page the deck, not the agent, writes a line with:

- **The agent's name and status.**
- **composed**, with a time, and how long ago that was, such as `2m ago`, or **no page yet**.
- **page requested** or **update requested**: the deck has asked the agent, and its answer has not arrived. What you see until then is the last page.
- **Not answering**, in amber: the agent has not sent a page within 5 minutes of being asked. The page and its buttons stay usable.
- **Refresh**, which asks the agent for a whole new page now. If it has not answered the last request yet, it is not asked again, and Brief says so.

Everything inside the page is the agent's choice: what it shows, how it is laid out and which buttons it offers. To change it, tell the agent in its terminal, such as "put each pull request on its own in your Brief" or "add a form to your Brief where I can type the percentage" ([Forms, filters, diagrams and charts](#forms-filters-diagrams-and-charts)).

### When there is no page, or it may be out of date

| Brief says | What it means | What you do |
| --- | --- | --- |
| **Waiting for the agent's page…**, under a picture of a page | The deck asked the agent, and its first page can still come. | Wait. |
| **The agent has not sent the page it was asked for more than 5 minutes ago.** | The agent is **Not answering**. | Check its terminal, or press **Refresh** to ask again. |
| The agent's name and **needs you in its terminal before it can send a page** | It waits there for your answer. | Press **Open Terminal**. |
| **This agent has not sent a page yet.** | No page was asked for, or the request failed; the reason is shown. | Press **Refresh**. |
| **This deck does not support Brief yet.** | The daemon is from an earlier release. Nothing was sent to the agent. | Upgrade the deck ([a remote one](desktop/daemons.md#upgrade-a-remote-daemon) from the Dashboard). |
| **This agent has ended or was replaced** | There is no Brief to show, and nothing can be asked. The pane stays open so you can read any warning about a press. | Choose **Terminal** to close the pane. |
| The daemon's name and **is not answering** | The page may be out of date, and the agent cannot be asked. | Wait for the daemon, or see [When a daemon is not there](desktop/dashboard.md#when-a-daemon-is-not-there). |
| **This may be out of date** | The deck could not read the page again, so the last one stays. | Press **Refresh**. |
| **This agent has no pane on its deck** | It cannot be asked for a Brief. | Nothing to do here. |

A page too large to draw (over 128 KiB) shows a note asking for a smaller one: ask the agent in its terminal.

## When the agent needs you in its terminal

An agent's questions and permission prompts are answered in its terminal, never in Brief. While an agent waits on you there, its **Terminal** tab reads **Needs you**, in amber, whichever tab you are on. It goes when the agent stops waiting.

If the agent needs you before it has finished with a button you pressed, a line under the page says that it **needs you in its terminal**, with **Open Terminal**, which takes you there. The line stays when the agent updates its page meanwhile, and goes when the agent stops waiting.

For a button you pressed before you restarted the app, or in another window, the app cannot always tell whether the agent has finished with it, so the line can be missing, or show for another question. The **Terminal** tab reads **Needs you** either way.

**Needs you** follows the agent's status: **Needs input** or **Blocked** ([Which agents report which status](session-management.md#which-agents-report-which-status)). Agents report these differently, so for some of them check the terminal yourself:

| Agent | Shows Needs you for | Does not show it for |
| --- | --- | --- |
| Claude Code, Codex, OpenCode | Permission prompts, questions, and an exhausted usage limit or credit | A few questions Claude Code asks as it starts |
| Antigravity | Permission prompts and trusting a folder | An exhausted usage limit |
| Pi | Dialogs that other Pi extensions show; Pi asks for no permissions of its own | An exhausted usage limit |
| A plain shell, or an agent without the deck's hooks | Nothing: it reports no status | Anything it asks |

## Forms, filters, diagrams and charts

A page in Brief can have parts that work as you use them: a form you fill in, a filter or a sort for a long list, a diagram or a chart. This is in the desktop app, on Linux and on macOS 14 or newer; on an older macOS such a page is replaced by a note that says so, and pages without these parts work as usual.

**Ask for it in the agent's terminal**, in your own words. The agent sends the new page when you ask, or choose **Brief** and press **Refresh**:

- "In your Brief, let me type the rollout percentage and show the steps as a diagram."
- "Compare the build times of the last ten runs in a chart in your Brief."
- "Add a filter by owner to the list of issues in your Brief."

For diagrams and charts, the app brings the Mermaid, Chart.js and D3 libraries, so the page needs no network and you install nothing.

**The page is kept apart from everything else.** It runs in a sandbox with no network and no access to the app or other agents. It can read a file of yours only if you choose that file in the page, and it keeps nothing after it closes.

**Nothing is sent until you press Send.** When you submit a form, or press any button that sends on such a page, the page makes way for the deck's own question, **The page asks to send this text**, with the exact text. **Send** sends it to the agent, and **Cancel** or `Escape` sends nothing. A link asks first too, with its address and **Open**. A page that has only buttons and text, with nothing of its own running, still sends with one click ([Act on the page](#act-on-the-page)).

**With the keyboard**, press **Move the keyboard into the page** above it, and `F6` to come back.

**When the agent updates the page**, what you typed stays in the parts it did not change. It is lost when the agent changes the form you typed in or how the page works, and when you close the agent's pane.

### When such a page is hidden or closed

| You see | What it means | What you do |
| --- | --- | --- |
| The page is gone while a dialog or menu is open | The page makes way for it. | Close the dialog or menu; the page comes back as you left it. |
| A smaller page beside a notice | The page makes room for the notice. | Nothing, or dismiss the notice. |
| **A notice of the app takes this page's place** | Too little room is left to show the page. | Dismiss the notice, or make the window larger. |
| **There is too little room to show this page** | The window is too small for the page at this zoom. | Make the window larger, or zoom out. |
| **This page stopped responding**, **used too much memory** (more than 1.5 GB), **sent too many messages at once** or **crashed** | The deck closed the page, so that it does not slow down the app or your machine. The agent keeps running. | Press **Reload**. If it happens again, tell the agent in its terminal. What you typed is gone. |
| **Too many pages with scripts are open** | At most four can be open at once, and a page being closed counts until it has ended. | Wait a moment, then press **Reload**. |
| A notice that a closed page **may still be running** | The deck could not stop it yet, and keeps trying. | Nothing; if the notice stays, quit the app and open it again. |
| **DOT Deck shows pages with scripts on macOS 14 or later** | This Mac's system cannot keep the page off the network. | Ask the agent for a page without scripts, or update macOS. |

## Act on the page

A button sends its text to the agent whose page it is, as your own message, and nothing else: it runs no command and reaches no other agent. The agent gets exactly the text the deck shows you before it is sent, with nothing added. On a page with [forms, filters, diagrams or charts](#forms-filters-diagrams-and-charts) of its own, every press asks you to confirm the text first.

- **See what a button sends:** point at it, or move to it with `Tab`. A **Sends to** box over the foot of the page shows the whole text. If it is longer than the box, scroll it, or press `Page Down` and `Page Up`.
- **Confirm before it goes:** a button the agent marked for review, such as one that merges or releases, opens a step under the page with the exact text, **Send this text** and **Cancel**. Nothing is sent until you press **Send this text**.
- **One answer per decision:** once you press one of the buttons of a decision, such as Merge and Hold for one pull request, the others are dimmed until the agent updates its page or your press turns out not sent. A form's answer to the same decision is held with them.

After a press the agent usually writes a short line beside the button, such as **Working on …**, does the work, and updates every part of the page the result changed.

### What the pressed button shows

The button shows an icon for its press. Point at it to read why; under the page the deck keeps the full record with the text that went out.

| The button shows | What it means | What you do |
| --- | --- | --- |
| A turning circle, teal | Sending | Nothing |
| An hourglass, dashed amber edge | Waiting until the agent is idle, or an earlier press has gone | Nothing, or **Cancel** it under the page |
| A warning triangle and a reason, such as **You have text in its input box** | Waiting for you to sort something out in the agent's terminal | Do that, or **Cancel** |
| A warning triangle after it was delivered | The agent is asking you something in its terminal, is blocked, or stopped with an error | Open its terminal |
| A turning gear, teal | Delivered, and the agent is working on it | Nothing |
| A check, green | Delivered, and the deck has not seen the agent work on it | Nothing |
| A check in circling arrows and **Finished without an update** | The agent stopped working without updating its page | Press **Refresh** |
| A cross and **Not sent**, with the reason, red | It was not sent | Do what the reason says, or press again |
| A question mark and **Not confirmed**, amber | It may or may not have reached the agent | See [When a press is not confirmed](#when-a-press-is-not-confirmed) |

A press keeps its line under the page while you use other tabs and other agents. If your system asks for reduced motion, the icons pulse instead of turning.

### When the page changes as you press

If the agent updates its page at the moment you press, the deck sends the press only when the new page still has the same button for the same decision. For half a second after an update, a button that is new, changed or moved sends nothing. An update also closes an open **Send this text** step.

Each time you see **Nothing was sent** and why. Read the page, then choose again. A button that says only **Yes** may now belong to another question, so check its text first.

### Choices and text fields

A page can also be built from the deck's own parts, with choices, checkboxes and text boxes whose values go into a button's text. The button then shows the finished text before you press it.

A text box takes at most 4000 characters. Invisible characters, and ones that change the order text reads in, are refused, and the box names the character. A text that would start with `/`, `!` or `#` cannot be sent, because the agent would read it as a command; start with a word.

A page the agent designed itself can have a form of its own, and the deck shows you the finished text before it is sent ([Forms, filters, diagrams and charts](#forms-filters-diagrams-and-charts)). The same limits apply to that text. What you typed stays while you go to **Terminal** and back, as long as you stay on the same agent and it does not change the form. To write to the agent in your own words, you can always use its terminal.

A part your app cannot draw reads "This part needs a newer version of the app."; upgrade the app to see it.

## Links and badges the deck checks

- **A pull request, issue or CI run** named in the page can carry a badge the deck fills in from GitHub: its number, title and state, such as open, draft, merged, conflicts, CI failing, changes requested, needs review or ready to merge.
- **An agent** named in the page shows its live status.
- **Opening one:** press the badge, or move to it with `Tab` and press `Enter`. A pull request, issue or CI page opens in your browser, and an agent opens its pane. An underlined badge opens something; one inside a button, a link or the heading of a section that folds only shows the state, and a press there presses what is around it. A page with forms, filters, diagrams or charts of its own asks you first. If the deck has not checked it, nothing opens and Brief says why.
- **An ordinary link** opens in your browser, and shows its address before you press it. Only `http` and `https` links open.

The deck keeps the badges current until the agent sends another page or stops. Some pages can change a badge after the deck filled it in, and you cannot tell by looking. **Before you act on a badge that matters**, open the link and check on GitHub; for an agent, look at the Dashboard.

Nothing in a page is loaded from the network.

## When a press is not confirmed

**Not confirmed** means the press may have reached the agent. The deck never sends it again by itself, and its button sends nothing until you settle it. Check the agent's terminal, then use what is offered under the page:

- **Check again** asks the deck what became of the press, and sends nothing.
- **Press again** sends the text as a new press. The agent may then get it twice, so check its terminal first. For an answer you gave in a form, it shows the exact text and asks you to confirm it first.
- **I checked, clear this** removes the warning and sends nothing. The button works again.

If the agent stops before a press is confirmed, a warning keeps the exact text until you remove it with the **×**, which sends nothing. Check what the agent did first. Where you see the warning depends on the agent's pane:

- **The pane is still there**, with the same agent, a restarted one or another one: the warning is in that pane's Brief. If another agent has the pane now, the warning names the one you pressed the button for. **Press again** is offered when a button on the page shown now sends the same text, and for an answer you gave in a form. The warning is there even when Brief has no page to show, for example because the deck needs an update.
- **The pane is gone:** the warning is at the top of the Dashboard, with the agent's name when the deck knows it. There is no **Press again**, because there is no agent to send it to. If the pane comes back, the warning moves to its Brief.

No other pane's Brief shows the warning. Quitting the app removes it.

**Pressing the same button twice sends one press.** While the first may still arrive, the button sends nothing. If a new page no longer has that button, one that sends the same text is held in its place. A different button that is on the page beside it is not held, even when it sends the same text, so pressing both sends both. A form's answer is held the same way: the same text is not sent again while the first may still arrive. The button works again once the press is delivered, cancelled, not sent or cleared.

**After you restart the app**, presses the deck still lists hold their buttons and forms as before. The app does not remember one whose answer was lost before the restart, so check the agent's terminal before you press that button again.

## How a press reaches the agent

A press goes in once the agent is idle, one per turn, in order. Until then it reads **Waiting** with the reason and **Cancel**.

| Agent | How a press reaches it |
| --- | --- |
| Claude Code, Codex, Antigravity | Typed into its input box and submitted, once the box is empty. Submit or clear text you left there. |
| OpenCode, Pi | Sent as your message through the deck's integration; its input box is left alone. |
| An agent the deck can't identify, such as one behind a launcher script | Sent to its inbox. Declare `agent = "claude"` (or another) in the role ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)). |
| Claude Code started with `--ax-screen-reader` | Sent to its inbox. Start it without that option to have presses typed. |

- If the deck cannot tell for two minutes whether the input box is empty, it sends the press to the agent's inbox instead ([A press waits two minutes or longer](#a-press-waits-two-minutes-or-longer)).
- If an OpenCode or Pi press goes to the inbox, its integration is from an earlier release or not connected: restart the agent from the deck. For OpenCode, run `dot-agent-deck hooks install --agent opencode` first.

### A press waits two minutes or longer

The line under the page reads **Waiting: the deck can't check yet that its input box is empty, and keeps trying**, although the box is empty and the agent is idle. This happens after something was typed into the agent's terminal:

| Agent | Where it runs | How long presses to it wait like this |
| --- | --- | --- |
| Claude Code, Codex | macOS | From the first key typed into its terminal until you restart the agent |
| Claude Code, Codex | Linux | Only when the deck can't check its box ([Claude Code](orchestration-delivery.md#how-the-deck-checks-claude-codes-input-box), [Codex](orchestration-delivery.md#how-the-deck-checks-codexs-input-box)) |
| Antigravity | macOS and Linux | From when you type into its input box, which a choice in one of its dialogs usually is not, until you send it a prompt there |

**Nothing is lost.** After two minutes the deck sends the press to the agent's inbox. If the agent starts working meanwhile, for example on a page you asked for, the two minutes start again once it is idle.

- **Claude Code** usually takes the press from its inbox by itself. If an agent does not, send it any prompt in its terminal, and it takes the press with it.
- **To answer at once**, press **Cancel** under the page and type your answer in the agent's terminal.

## What it costs

Nothing for agents whose Brief you do not open. The deck asks an agent for a page only when you choose **Brief** or press **Refresh**, and it asks that agent alone: nothing is asked when the app starts, on a timer or of other agents.

An answer takes the agent one turn, so it uses tokens and can take a while if the agent is busy. The deck does not ask again for a page less than a minute old, or while a request is unanswered, even if you open Brief several times or in several windows.

When you open Brief on an older page, the agent is asked to update only the parts that changed. Parts that did not change keep your scroll position and what you opened. **Refresh** asks for a whole new page.

Agents are told to send a page only when the deck or you ask, or after a press, and to say anything urgent in their terminal. Pages are kept while the daemon runs; after it restarts, opening Brief asks again.

## How an agent composes its Brief

You do not have to teach it: the deck's request names the commands to run. They run inside the agent's own pane, and an agent can send only its own Brief.

```bash
dot-agent-deck brief catalog --catalog-version 4
dot-agent-deck brief send --file brief.json
dot-agent-deck brief get
dot-agent-deck brief send --sections changed.html
```

- `brief catalog` prints how to compose a Brief and what it may use. Without `--catalog-version` it prints version 1; version 3 adds the page an agent designs in HTML, and version 4 lets that page have forms, filters, diagrams and charts of its own.
- `brief send --file` sends the whole Brief, from a file or, with `-`, standard input.
- `brief get` prints the Brief the deck holds for this agent, with its revision.
- `brief send --sections` replaces only the parts of the page with the same names as those in the file.

`dot-agent-deck fleet …` is another name for the same commands, so instructions written for earlier releases keep working.

| Exit code | Meaning |
| --- | --- |
| `0` | Done. A send prints `Brief accepted (revision N).` |
| `1` | Refused or failed, with the reasons: for example, the Brief breaks the catalog's rules, a button's text starts with `/`, `!` or `#`, the command ran outside a deck pane, or `brief get` found no Brief. |
| `2` | The running daemon is from an earlier release and does not support it. Upgrade it. |
| `3` | No daemon is running. |

What some agents need:

- **Codex** in its `workspace-write` sandbox needs network access for `brief send`: start it with `-c "sandbox_workspace_write.network_access=true"` ([Codex as a role or worker](troubleshooting-agents.md#codex-as-a-role-or-worker-allow-sandbox-network-access)).
- **Antigravity** gets the request too, but has not been checked composing a Brief.
- An agent whose own sandbox stops it running `dot-agent-deck` cannot send a Brief.

### Tell agents in this repository what to show

Put guidance for every agent's Brief in the repository's `.dot-agent-deck.toml`, in a `[fleet_view]` table with a `guidance` key, **after every top-level key**, at the end of the file:

```toml
[fleet_view]
guidance = """
For each issue the page shows, say whether it is ready to start and, if not, why.
Show each pull request's next step as a button.
Leave out issues a bot opened, such as Renovate's Dependency Dashboard.
"""
```

`dot-agent-deck brief catalog` prints it under **Guidance for this repository**, from the folder the agent runs it in. The catalog's own rules still win, and text past 8000 characters is cut ([Configuration](configuration.md#tell-agents-what-to-show-in-their-brief)).

## In the TUI

The TUI has no Brief. Open the agent's pane and ask it what it did and what needs you; it answers in its own words, and you reply by typing.

## Sections that moved to other pages

Brief replaces the Fleet view the Dashboard had in earlier releases. These headings are from its page; each keeps a pointer here so older links still land.

### Fleet View

Now [Brief](brief.md#open-an-agents-brief), in each agent's own pane.

### Turn it on

There is nothing to turn on: [Open an agent's Brief](brief.md#open-an-agents-brief).

### A page designed for the situation

Moved to [How an agent composes its Brief](brief.md#how-an-agent-composes-its-brief).

### What the deck checks itself

Moved to [Links and badges the deck checks](brief.md#links-and-badges-the-deck-checks).

### Items: one thing that needs you, in one place

Moved to [Act on the page](brief.md#act-on-the-page).

### Act on it

Moved to [Act on the page](brief.md#act-on-the-page).

### The same text is not sent twice

Moved to [When a press is not confirmed](brief.md#when-a-press-is-not-confirmed).

### When the dispatcher stops first

Moved to [When a press is not confirmed](brief.md#when-a-press-is-not-confirmed).

### How a press reaches the dispatcher

Moved to [How a press reaches the agent](brief.md#how-a-press-reaches-the-agent).

### Message the dispatcher

The message box and the replies above it are gone. Write to the agent in its [terminal](brief.md#when-the-agent-needs-you-in-its-terminal), where it answers you.

### How a dispatcher composes its view

Moved to [How an agent composes its Brief](brief.md#how-an-agent-composes-its-brief).

### Tell dispatchers in this repository what to show

Moved to [Tell agents in this repository what to show](brief.md#tell-agents-in-this-repository-what-to-show).
