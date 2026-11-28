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

- **A pull request** shows its state and the deck's word for it: merged, closed, draft, conflicts with `main`, CI failing, changes requested, CI running, needs a person, needs review, or ready to merge. "Needs a person" comes from a label such as `needs-human-eye`, and the pull request's labels are shown with it.
- **An issue** shows whether it is open or closed, and its labels.
- **`main`'s CI** shows whether the checks on the newest commit of the repository's default branch are passing, failing or running.
- **An agent** shows its live status, as in the Table view.

The deck keeps these current from the time a dispatcher's view arrives until the dispatcher sends a new one or stops, with the same checks [Agent Cards](desktop/agent-cards.md#pull-requests-and-issues-on-a-card) uses.

## Act on it

Every control in a view sends text to the dispatcher that composed it, and nothing else: no control runs a command, and none reaches another agent. The dispatcher picks the control that fits each decision: a button for an answer it can predict (merge it, hold it), choices or checkboxes when you can pick several things, and a text box for anything it cannot predict.

**A button shows exactly the text it sends.** Its label is the text. When it includes what you picked in the view's choices or typed in its text box, the app shows the finished text before it goes. After you press it, the item shows the text that was sent, when, and whether it was delivered to the dispatcher or is waiting in its inbox. A press acts only on the view you made it in: if the dispatcher has sent a newer view or was restarted in the meantime, nothing is sent and the button says so; press again in the view now shown.

A character you cannot see, or one that changes the order text reads in, is never sent hidden. The deck refuses a dispatcher's view that has one, and a text box you paste one into says so: the buttons that use that text stay disabled until you remove it. The characters refused are control characters (a tab and a line break are fine), text-direction characters such as a right-to-left override, zero-width spaces, the word joiner, the soft hyphen, the byte-order mark, invisible format characters such as the Arabic number sign U+0600, Unicode tag characters, and the other characters that draw nothing. Tag characters are also how the England, Scotland and Wales flags are spelled, so those flags are refused; country flags such as 🇬🇧 are not.

Joined emoji and joined writing are accepted. A zero-width joiner or non-joiner between two visible characters, as in 👨‍👩‍👧‍👦, 🏳️‍🌈 or a Persian word such as می‌خواهم, is fine; at the start or end of the text, next to a space or next to another joiner it is refused. An emoji style selector is fine straight after the emoji it styles (❤️) and in a keycap such as 1️⃣, and refused anywhere else, including twice in a row. Text and timeline entries in a view draw all of these as themselves. **In a button's text**, and in the text shown as sent, the joiners and selectors of an emoji appear as markers such as `⟦U+200D⟧`, with a note under it, because a button shows every character it sends; the button still works and sends the emoji exactly. A text box also takes at most 4000 characters, and a one-line box no line break.

A view is also refused when it nests more than 32 levels below its top component, since the app draws no deeper; `fleet catalog` lists this limit with the others.

Work that is going well usually offers no controls, since nothing waits on you there.

## What it costs

Nothing for your agents unless you open Fleet: the deck asks no agent anything, and spends no tokens, while no one has Fleet open. The only work it does without you is checking the pull requests, issues and `main` CI that a dispatcher's latest view names, as described above; a dispatcher that has never sent a view costs no checks at all.

When you open Fleet, the last view shows at once, with its time. The deck asks the dispatcher for a fresh one only when you press **Refresh**, or when the view you would see is more than 10 minutes old. Composing a view takes the dispatcher a turn, in which it may ask its units how they are doing first, so a fresh view can take a while to arrive; it replaces the old one when it does.

A dispatcher that has not answered within 5 minutes is marked **not answering**. Its last view stays, and its controls stay usable: what you press waits in the dispatcher's inbox until it next takes a message. **Refresh** asks it again.

The deck keeps views only while it runs: after the deck's daemon restarts, every dispatcher's view is gone until the next time you open Fleet and the dispatcher answers.

## How a dispatcher composes its view

You do not have to tell the dispatcher how. A dispatcher is told when it starts that the deck may ask it for a fleet view, and each request the deck sends it names the two commands it needs, run in its own pane:

```bash
dot-agent-deck fleet catalog
dot-agent-deck fleet send --file view.json
```

`fleet catalog` prints the components a view can use and what each one draws, with an example; it matches the installed version of the deck. `fleet send` sends the view, from a file or from standard input with `--file -`, and checks it first: a view that uses anything outside the catalog is refused with the reasons, so the dispatcher can fix it and send it again.

| `fleet send` exits with | Meaning |
| --- | --- |
| `0` | The view was accepted: `Fleet view accepted (revision N)`. |
| `1` | The view was refused, with the reasons printed, or it was sent from a pane that is not a dispatcher. Only a dispatcher composes a fleet view. |
| `2` | The daemon is from a release without Fleet. |
| `3` | No daemon is running for this pane. |

A dispatcher on any agent the deck supports (Claude Code, Codex, OpenCode, Pi, Devin or Antigravity) can compose a view: the request arrives as a deck message, and composing takes only those two commands. An agent kept by its own sandbox from running `dot-agent-deck` cannot send one, and its Fleet keeps showing the last view it sent, if any. **A Codex dispatcher** in Codex's `workspace-write` sandbox needs network access allowed for `fleet send` to reach the deck: start it with `-c "sandbox_workspace_write.network_access=true"`, as [Codex as a role or worker: allow sandbox network access](troubleshooting.md#codex-as-a-role-or-worker-allow-sandbox-network-access) shows. Without it, `fleet send` cannot reach the deck, and the Fleet view keeps showing the dispatcher's last view, if any.

## By voice

With [voice control](desktop/voice.md) on, on the Dashboard:

| Say | What happens |
| --- | --- |
| "show fleet" or "show the fleet view" | Switches the Dashboard to the Fleet view. |
| "refresh fleet view" | Asks every dispatcher on the Fleet view for a fresh view, as each one's **Refresh** does. It works while the Fleet view is on screen; from Table or Cards nothing is asked and the app says to open Fleet first. |
| "press" and a button's whole text, such as "press hold 2523" | Presses the Fleet view's button with that text, which sends exactly its text to its dispatcher. Say all of it: saying only part of a button's text, such as "merge 2523" for "Merge #2523 and force-push main", sends nothing, and the app reads the whole text back so you can say it. When more than one button matches, nothing is sent and the app says so. |
| "pick" and an option's whole text, such as "pick merge" or "pick alpha and beta" | Picks that option (or, in a choice that takes several, those options) in the Fleet view's choice that offers it. A pick sends nothing: the buttons that use the choice show their new text, and you press one to send it. When no choice offers the option, more than one does, one choice has two options that sound the same (such as "Merge" and "merge"), your words could be one option or several (an option "alpha and beta" in one choice, "alpha" and "beta" in another), or you said only part of one, nothing is picked and the app says so. |
| "unpick" and an option's whole text, such as "unpick gamma" | Takes that option back out of the choice that offers it, including one the dispatcher picked for you. Like a pick it sends nothing, and the same rules apply: nothing changes when the option is not picked, not offered, offered by more than one choice, or sounds like another option of its choice. "Unpick" only takes options out: it never empties a choice, and when your words are also a choice's label nothing changes. |
| "clear" and a choice's label, such as "clear which", or "clear picks" | Takes everything out of that choice. "Clear picks" works when only one choice on the Fleet view has anything picked; otherwise say the choice's label. "Clear" only empties a choice by its label: when the words name an option instead, or an option as well, nothing changes, and to take one option out you say "unpick". |

Voice compares words, so it does not press a button or pick an option whose text has a symbol that would change the meaning if left unsaid: a math or comparison sign (`−1`, `≠`, `<`, `=`, `+`), a minus or dash next to a number (`-1`), `%`, a currency sign, or an emoji or other symbol (`Ship 🇬🇧`). Saying "set retries 1" never sends "Set retries −1": nothing is sent, and the app reads the whole text back and asks you to press or pick it with the mouse or keyboard. Ordinary punctuation such as `#`, a comma or a hyphen inside a word does not matter: "press hold 2523" sends "Hold #2523".

Text boxes in a view are typed into with the keyboard; voice picks and unpicks choices and presses buttons.

## In the TUI

The TUI has no Fleet view yet. It follows once Fleet has proved itself in the desktop app. In the TUI, open the dispatcher's pane and ask it what its units did and what needs you; it answers in its own words, and you reply by typing.
