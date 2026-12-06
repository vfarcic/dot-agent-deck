# Message delivery

DOT Deck (`dot-agent-deck`) puts tasks, worker reports, dispatch results, scheduled prompts and deck notices in the recipient agent's inbox, and the agent's installed integration hands them over, or the deck types a one-line "doorbell" into the agent asking it to fetch them. This page says what each agent's card or tile shows while a message waits, what to do when one is stuck, which agents wake on their own, how the deck checks an input box before typing into it, and how to turn the doorbell off with `dot-agent-deck config set doorbell.<agent> false`. Delivery works the same in the desktop app and the TUI; `dot-agent-deck daemon status` shows it from a terminal.

## Delivery in the desktop app and the TUI

The installed hooks, plugin or extension hand waiting messages to the agent and acknowledge receipt. A successful `delegate` means the task was accepted; delivery and finishing the work are separate steps. Delivered means the agent received the message; read its `work-done` report to judge the result.

Both clients show `✉N queued` while messages await acknowledgement and `✉ delivered` after receipt when nothing remains pending. On a TUI card that line sits beside the status, moves to the right end of the `Dir:` row where it would cut the agent's name short, and shortens to `✉N` on a narrow card ([Message delivery](session-management.md#message-delivery)). In the desktop app it is on the agent's tile and in its open pane.

If messages wait longer than a wake-up normally takes while the agent is not working, both clients show `✉N waiting to wake: send it a prompt`: nothing the deck can do wakes the agent, for example because it did not answer the doorbell. When an agent's own wake-up is set up but has not passed on a message for five minutes while the agent is idle, the deck rings the doorbell instead, for Claude Code, Codex and Antigravity, and only when it can see an empty input box. For OpenCode, Pi and Devin it shows the messages as waiting, with the reason when it has one. Send the agent any prompt: it takes its messages at the start or end of its next turn, and the badge goes back to `✉N queued` or `✉ delivered`.

### Why a message is waiting

When the deck can tell what is keeping the doorbell from ringing, the desktop tile and the TUI card say so under the agent's directory, and the badge keeps only the count:

| Card or tile says | What it means | What to do |
|---|---|---|
| `✉N waiting: there may be an unsent draft. Send it or clear it.` | The deck's check of the agent's input box found it not empty: text, spaces or empty lines you left there. | Send it, or clear it with any keys; the deck checks again and rings once the box is empty. Checked for Claude Code and Codex on Linux ([how the deck checks an input box](#a-deck-prompt-waits-while-you-have-an-unsent-draft)). |
| `✉N waiting: ask the agent to run dot-agent-deck inbox fetch; reinstall the deck integration to restore automatic delivery` | Something was typed into a Claude Code whose box the deck can't check (a launcher script whose role lacks `agent = "claude"`, a launcher running another copy of Claude Code, or macOS). The deck doesn't ring it again until it restarts. | Ask the agent to run `dot-agent-deck inbox fetch`, or send it a prompt; clearing the box doesn't help. For delivery without the doorbell, run `dot-agent-deck hooks install`, then restart Claude Code from the deck once it has taken its messages. |
| `✉N waiting: the deck can't check this agent's input box. Check its pane.` | Something was typed into the box of a Claude Code or Codex the deck normally checks, and it can't check it now: it is still reading the agent's version, its last checks didn't complete (common on a busy machine), the box holds a prompt recalled with Up, or one of the conditions in [What stops the check for Claude Code](#what-stops-the-check-for-claude-code) or [What stops the check for Codex](#what-stops-the-check-for-codex) applies. | Look at the agent's pane and send it a prompt to have it take its messages. Clear a recalled prompt. For a passing cause the deck tries again later; for the conditions those sections list, it doesn't check that agent's box again until the agent restarts. |
| `✉N waiting: a paste into its input has not finished.` | A paste into the agent's pane has started and not ended. | Finish or cancel the paste. |
| `✉N not yet taken: the agent may be waiting at a prompt. Check its pane.` | The agent is waiting for an answer, such as a permission prompt or a dialog, or the deck found no input box it could type into. | Answer what the pane asks, or send the agent a prompt. |
| `✉N not taken: the agent shows as busy but has sent nothing for a while. Ask it to run dot-agent-deck inbox fetch.` | The card or tile shows the agent thinking or working, but its messages have waited 15 minutes with no tool use and no status change. Its turn may have ended without the deck seeing it. | If the pane shows it idle, ask it there to run `dot-agent-deck inbox fetch` and continue. If it really is working, for example on one long command, wait: the words go once it does something the deck sees. |
| `✉N waiting for the agent to fetch it. Send it a prompt.` | The deck doesn't type the doorbell into this agent: you [turned it off](#turn-the-doorbell-off-for-an-agent), the deck does not type into this agent, it could not read the agent's version at start, or something was typed into a Codex whose box it can't check (a shell or launcher not naming Codex without `agent = "codex"`, a launcher the deck can't follow such as `ssh host codex`, Codex typed into a shell pane, or macOS), which keeps the doorbell off until Codex restarts. | Type a prompt in the agent's own pane; it takes its waiting messages at that turn ([troubleshooting](troubleshooting-messages.md#a-card-says-waiting-for-the-agent-to-fetch-it-send-it-a-prompt)). |
| `✉N waiting: the agent did not take the deck's Enter. Send it a prompt.` | The deck typed its line and pressed Enter, the agent did not submit it, and the deck deleted the line. It doesn't ring again until the agent ends a turn or the messages are taken. | Send the agent a prompt. |
| `✉N waiting: the deck's notice may be in its input. Check it before Enter.` (with no messages waiting: `The deck's notice may be in its input. Check it before pressing Enter.`) | The deck could not confirm what happened to the line it typed, so it may still be in the input box, possibly beside your own text. | Delete the deck's line, or send it to have the agent fetch its messages. The deck types nothing more until you submit or clear the box and a check finds it empty; for an agent whose box it can't check, the doorbell stays off until the agent restarts. |
| `✉N waiting: a dialog may have taken the deck's keys. Check its pane.` (with no messages waiting: `A dialog may have taken the deck's keys. Check the agent's pane.`) | A dialog appeared while the deck was typing, so some of its keys may have gone to the dialog. | Check what the dialog did. The deck types nothing more until you submit or clear the input box and a check finds it empty. |

These words go away by themselves once the agent takes its messages or starts working, except the last two, which go once you submit or clear the agent's input box.

### A message that is not delivered

If a message cannot be delivered, the recipient shows **Error** (desktop **error**) and a `not delivered: …` notice. When the agent's pane ended first, the notice says what ended, such as `not delivered: the command started in the agent's pane exited (code 1) before taking this message`. The TUI keeps that agent's card, with the notice, until you restart or close the agent. The desktop app takes the agent's tile off the dashboard once its pane ends, so there the notice is in the evidence rail, and an orchestration role's row says it exited and why ([A role card says "Exited"](orchestration.md#a-role-card-says-exited)). A pane ending doesn't prove that an agent started in the background ended, so check before you restart the agent or give its message to another ([troubleshooting](troubleshooting-messages.md#a-message-says-not-delivered)).

If the deck reported a task as not delivered, check the agent's pane before posting it again: the agent may take it after all. The orchestrator may then be told the task arrived, and the agent's card or tile may leave its error state once no other delivery error remains. Go by the pane, not by whether that notice arrives.

### `held` and the list of held agents

While the deck holds a message for one of the reasons in [Why a message is waiting](#why-a-message-is-waiting), the agent's desktop tile and agent-dashboard row, and its TUI card, say `held` beside its status, which still says what the agent is doing. In the desktop app, hover over `held` for the reason.

Both clients also name the held agents at the top of the screen, whichever tab or agent you are on, for example `✉ held: release / orchestrator, my-agent`:

- The TUI shows it after the tabs in the tab bar, shortening the tab names to make room (or on the dashboard's title row when only the Dashboard tab is open). The desktop app shows it in its top bar, on the deck and on the agent dashboard, naming held agents on every daemon the dashboard shows.
- Click a name to go to that agent: the desktop app opens its pane, and the TUI switches to its tab and selects its card. In the desktop app, hovering over a name shows its reason.
- With more than three held agents it shows a count, for example `✉ 4 held`, and so does the TUI when its row is too narrow for the names; in the desktop app, hover over the count to see who they are.
- It lists the agents whose card, tile or row says `held` on a daemon that is answering, and goes when the reason goes; switching tabs or reconnecting doesn't clear it. When a daemon stops answering, the desktop app shows an open agent's last report greyed (`last seen` status and `held` marker included) and the top bar stops naming it until the daemon answers again.

### How the deck confirms a message reached the agent

- **Claude Code:** confirmed once its session transcript shows it took the prompt carrying the message (without a transcript, about 20 seconds after hand-over). A prompt another of your `UserPromptSubmit` hooks blocks does not count: Claude Code puts it back in its input box, the card says the message is not yet taken, and pressing Enter in the agent's pane sends it again.
- **OpenCode and Pi** report receipt themselves.
- **Codex:** confirmed once Codex's session log shows it took the message. Interrupting Codex (Esc) during the hand-over drops it, and it is sent again. If another of your `UserPromptSubmit` hooks blocks the prompt, Codex keeps the message and works on it at its next turn.
- **When the deck cannot tell**, it sends the message again, at most twice, with a line asking the agent to continue rather than restart work it already began. If it still cannot tell, both clients show `✉ delivery uncertain` (or `✉ N deliveries uncertain`) and explain it under the card's directory. A message also shows as uncertain, without being sent again, when for a few minutes the deck cannot check whether the agent started on it, or when the agent's deck integration stopped and nothing has taken its place.

For a **Pi** agent there is one more case. When Pi has been idle for a few minutes after the deck handed it a message, without starting on it, both clients show `✉ may not have reached the agent` (or `✉ N may not have reached the agent`), explained as: `the agent has been idle for a few minutes and the deck has not seen it start on this deck message, so the message may not have reached it. Retry sends it again, so the agent may get it twice. Cancel stops further delivery but cannot take back a copy the agent already has.` It usually means Pi could not start a turn, for example because it cannot reach its model provider, or is still starting. The notice sends nothing and goes when Pi starts working. Open the pane, fix what stopped Pi, then choose **Retry** or **Cancel** ([Retry or cancel a message](#retry-or-cancel-a-message)); after a Cancel, a delegated task's orchestrator is told the task may already have reached the worker.

### Retry or cancel a message

For an uncertain message, a Pi message that may not have reached the agent, or one the agent has held for an hour:

- **Desktop:** the tile lists the same rows, each with its whole explanation and **Retry** and **Cancel** buttons, in a list that scrolls. With voice control on, you can also say "retry the message to the coder" or "cancel the message to the coder" on the Daemons screen, and press the confirmation's button ([Voice Control](desktop/voice-commands.md#retrying-or-cancelling-a-deck-message)).
- **TUI:** select the card and press `i` to open **Deck messages**. Each row names the sender and subject; the selected row shows its whole explanation, which says what Retry would do. Press `r` to **Retry** (send it again, marked as a possible repeat) or `c` to **Cancel** (stop delivering it); `j`/`k` move between rows and Escape closes the list. When the window is too small to show the selected row's whole explanation, `r` sends nothing and says `make the window taller to see what Retry does` or `make the window wider to see what Retry does`: enlarge the window, or make its font smaller, and press `r` again.

What can happen next:

- If two people choose at the same time, or the message's state changed while you decided (for example Pi started on it), Retry answers `another client already acted on this message; the card shows where it stands now` or `this message no longer needs a decision`, and nothing is sent.
- A message the deck sent as many times as it allows offers only Cancel; post it again if it is still needed.
- A message the agent has held for an hour without starting on it shows a one-time reminder, `the agent has had a deck message for an hour without confirming it`, with the same two choices. It is not an error; the agent may still be working on it.
- An orchestrator whose task is uncertain, or was cancelled after it was handed over, is told it may already have reached the worker and asked to check the worker's pane before delegating it again; a correction may follow if the task reached the worker after all. A task cancelled before it was handed over is reported as not delivered.

### Messages can't reach this agent

If the deck refuses an agent's own requests for its messages while messages wait for it, both clients say `Messages can't reach this agent`, followed by the cause and `Restart it from the deck; messages addressed to it are not handed to the restarted agent, so have them sent again.`

- The desktop tile shows the whole notice under its directory.
- In the TUI the notice heads the card's notice row. When the card is too narrow, select it and press `i` to open **Deck messages**, which shows the whole notice (or says to make the window taller). With nothing else to decide it offers only **Close**; a delivery waiting on you keeps its **Retry** and **Cancel**.
- The notice clears once one of the agent's requests is accepted, or when the agent exits. Each orchestrator with a delegated task waiting for that agent gets one `worker cannot take its messages` message naming its tasks.

[Troubleshooting → An inbox request is refused](troubleshooting-messages.md#an-inbox-request-is-refused) lists the causes.

### Restarting an agent ends delivery to it

Restarting an agent, or its exiting, ends delivery to it: messages already waiting for it, uncertain ones included, are not handed to the agent that replaces it. They show as not delivered, an orchestrator is told about each task among them, and a job offered to it goes back to its pool. Post the others again, or delegate the task again, if they are still needed.

### Long turns

Long turns affect delivery the same way in the desktop app and the TUI:

- When OpenCode, Pi, or Claude Code with hooks from the deck's release, keeps a message queued behind a busy turn, the message waits for that turn to end, for as long as the turn lasts. The deck neither reports it as not delivered nor sends another copy meanwhile. After an hour without the agent starting on it, the card shows the one-time reminder described in [Retry or cancel a message](#retry-or-cancel-a-message). An offered job waits the same way ([Announcements and pooled jobs](orchestration-delegation.md#announcements-and-pooled-jobs)).
- An OpenCode or Pi agent that was already running before you upgraded the deck can still receive a second copy, marked as a possible repeat, after a long pause; restart the agent to avoid that.
- A message that arrives while Claude Code is mid-turn, such as one you started by typing a prompt, is held until that turn ends, so Claude Code takes it as a task of its own; if the turn still runs after about a minute, the deck hands it over anyway. If Claude Code is idle for about a minute without submitting it, the deck sends it again, marked as a possible repeat.
- In a Pi pane, pressing Escape while a deck message waits in Pi's queue, or moving Pi's queued messages back to its input box, can put that message's text in the input box. The deck sends the message again by itself, marked as a possible repeat; clear the restored text unless you want the agent to get the task twice.
- If the orchestrator was told a task has not reached its worker, it is asked to check the worker's pane before delegating again, and may be told later that the task arrived after all.

A message that an older `dot-agent-deck`'s hooks or `inbox fetch` took and never acknowledged becomes available again after the deck's wait, with the same id so an agent can recognise a repeat. After the delivery limit the deck stops retrying and shows `not delivered`, and a delegated task that stays unacknowledged produces a notice for its orchestrator.

### What the recipient's pane shows

- Deck messages show a `Sent by:` line. Reports from other agents are marked UNTRUSTED: read them as information.
- After refreshing Claude Code's hooks, native messages show `✉ dot-agent-deck message` in its pane.
- Codex's turn-end hand-over can appear as **Blocked by hook** with an explanation of the deck message; this is how the next task reaches Codex.
- The desktop app's handoff rail shows `delegated · queued`, `delivered · working`, `work-done` or `not delivered` for worker handoffs. The rail is desktop-only; in the TUI, follow the cards and the orchestrator's pane.

### Long messages saved to files

A long message can arrive as an excerpt naming a file with its full content, usually in the project's `.dot-agent-deck/` directory; read that file for the rest. If the deck cannot save the full content, it refuses the message and reports the problem to the sender. How long the deck keeps these files: [Orchestration → Files the deck writes](orchestration.md#files-the-deck-writes).

## Which agents wake for messages

Delivery behaves the same whether you watch the pane in the desktop app or the TUI. Run `dot-agent-deck hooks install` after upgrading the deck or an agent, then restart the agent to load the refreshed integration.

| Agent | What happens when a message arrives | Fallback or limitation |
|---|---|---|
| Claude Code | Native wake from version 2.1.296 with the integration installed; from 2.1.328 also after a turn that ended on an API error, such as an overloaded API. After a usage or credit limit (a **Blocked** card), messages wait until it works again. | When its own wake-up isn't working, or below 2.1.296, the deck types the doorbell. Its hooks must come from the deck's `dot-agent-deck` release; when older, the card says `this agent's deck hooks run a dot-agent-deck too old for its messages` and names the command to run, then restart Claude Code ([troubleshooting](troubleshooting-agents.md#a-card-says-the-deck-integration-is-out-of-date-too-old-or-not-connected); for a hook error, [Claude Code shows an error from the deck's hook](troubleshooting-messages.md#claude-code-shows-an-error-from-the-decks-hook)). A job not claimed within the deck's wait can go to the next worker while a Claude worker is busy. |
| Codex | Hooks hand messages over at turn end when it is busy. When it is idle with an empty input box, the deck types the doorbell, at the earliest about seven seconds after the empty box first appears, so a delegated Codex worker takes its task without a prompt. | Once anything was typed into its pane (text, an arrow key, Escape, a start-up dialog's answer), the deck rings only after [checking the box](#how-the-deck-checks-codexs-input-box); where it can't (a launcher it can't follow or that doesn't name Codex without `agent = "codex"`, Codex typed into a shell pane, macOS), the doorbell is off until Codex restarts. With untrusted hooks, the model runs `inbox fetch` itself when you ask it to, and needs `network_access = true`. Its hooks and `inbox fetch` must come from the daemon's release ([troubleshooting](troubleshooting-messages.md#codexs-deck-hook-or-inbox-fetch-shows-an-error)). |
| OpenCode | The full TUI receives messages through its TUI plugin. OpenCode 1.x's `--mini` receives them natively, with a redraw so they become visible (a partial frame can remain briefly). OpenCode 2's `opencode mini` receives them natively and keeps what you were typing, unless another OpenCode session starts in the same directory while it is starting ([Deck messages in `opencode mini`](agent-hooks.md#opencode-1x-and-2x)). | No doorbell. OpenCode 2 needs `--standalone` in each pane: the deck adds it to a command that runs `opencode` directly; a wrapper has to add it itself ([OpenCode 1.x and 2.x](agent-hooks.md#opencode-1x-and-2x)). On 1.x, if the deck cannot update `tui.json`, the plugin does not load and messages wait: add the entry by hand (below) and restart OpenCode from the deck. On 1.x, a `/models` choice before the first prompt is not readable; launch with `--model`. `attach`, `acp`, `web`, `pr` and `github` have not been measured; expect messages to wait there. |
| Pi | Native delivery while idle; follow-ups queue while busy. | No doorbell: while its extension is not connected, messages wait. The extension does not connect when Pi runs outside a deck pane; restart Pi inside the deck. A Pi with an older copy of the extension shows `this agent's deck integration is out of date; restart the agent to update it`: restart it, and the deck updates the extension as it starts Pi. |
| Devin | Devin takes its messages by running `dot-agent-deck inbox fetch`, which confirms each message it prints. | No native wake and no doorbell: ask Devin in its pane to run `dot-agent-deck inbox fetch`. |
| Antigravity | Hooks hand messages over at turn end when it is busy. When `agy` is idle with an empty input box, the deck types the doorbell, once `agy` has drawn its box, before its first prompt too, so a delegated worker takes its task without a prompt. | The deck rings only an `agy` it knows the pane runs: the command starts with `agy`, or the role declares `agent = "agy"` ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)); nothing while the box holds text or a dialog is up. Once you typed into its pane, messages wait until you send `agy` a prompt with Enter, with nothing typed after it. Answering a prompt or dialog (folder trust included) with one key (its number, Enter or Esc, after arrows if you like) doesn't count as typing if nothing follows it and the box was empty; a letter, a paste or any later key does. A turn that ends in an error hands nothing over. |

When the deck can't tell from a Codex pane's screen that its input box is empty, for example a Codex with no prompt yet in a pane under 32 rows whose height changed, it types nothing, and after a couple of minutes the card says `not yet taken: the agent may be waiting at a prompt. Check its pane.`

Where the table says messages wait with no doorbell, the card or tile says `waiting for the agent to fetch it. Send it a prompt.`, and a prompt you type in the agent's pane hands them over at that turn. For Claude Code, Codex and Antigravity, if an agent update makes the doorbell misbehave, [turn it off for that agent](#turn-the-doorbell-off-for-an-agent). `work-done --task-id` has not yet been checked with a real OpenCode or Devin worker ([What `work-done` prints](orchestration-delegation.md#what-work-done-prints)).

When OpenCode 1.x's installation reports that it left `tui.json` unchanged, add the exact path it prints to that file's `plugin` list, keeping your other entries, then restart OpenCode. The path depends on the configuration directory it found, for example:

```json
"plugin": ["/home/you/.config/opencode/dot-agent-deck-tui.js"]
```

## A deck prompt waits while you have an unsent draft

Native delivery does not type into your input box. When native wake is unavailable, the deck types a one-line doorbell into Claude Code, Codex or Antigravity, and only when the agent is idle, its input box is on screen and empty, and nothing has been typed into it since the deck last knew it was empty:

```text
(bmrtzx) dot-agent-deck: message m-… waiting, run: /home/you/.local/bin/dot-agent-deck inbox fetch
```

- **The full path** is the `dot-agent-deck` the daemon runs from, so the agent runs that copy even when another one comes first on its `PATH`; the `work-done`, `delegate` and reply commands the deck writes for agents name it the same way. To have agents use a different copy, start the deck from that copy and restart its daemon ([Recycling the daemon](troubleshooting.md#recycling-the-daemon)). `DOT_AGENT_DECK_BIN` changes the binary the agents' hooks, the OpenCode plugin and the Pi extension run, not the commands the deck writes ([Environment variables](configuration-environment.md#paths-and-endpoints)).
- **After an agent starts**, or a worker restarts for a new task, the doorbell waits until the agent is ready: Claude Code once its input box is on screen or it ends a turn; Codex about seven seconds after its empty box first appears; Antigravity once `agy` reports its box is up. If the deck does not recognise Claude Code's input box, it types nothing, and when Claude Code's own wake-up is not working the message waits until you type the first prompt or press Enter in the empty box ([troubleshooting](troubleshooting-messages.md#an-agent-shows-the-doorbell-instead-of-waking)).
- **Typing, then Enter.** The deck types the line, checks the box shows exactly that line, presses Enter, and checks the agent took it. A dialog that opens just before the Enter can still receive it. If the Enter is not taken, the deck deletes its line where it can confirm the box is empty afterwards; with Claude Code it leaves the line, and the card tells you to check the input box ([Why a message is waiting](#why-a-message-is-waiting)). Keys you type while the deck is typing are held, then sent exactly as you typed them.
- **What keeps the message queued:** anything but the empty box on screen, a menu or dialog over it, a pending permission or dialog answer, or anything typed since the deck last knew the box was empty (text, spaces or empty lines, arrow keys, Escape to interrupt a turn, keys a menu took). The deck's own line, once taken, doesn't count. No timeout forces the doorbell over what was typed, in either client.
- **Clearing the box.** After typing, the deck rings once a check finds the box empty, so clear it any way you like. It can check on Linux for Claude Code and Codex it started in the pane (the next two sections). For any other agent, and on macOS, the doorbell stays off for that agent from the first key typed until it restarts, and the card says why ([Why a message is waiting](#why-a-message-is-waiting)): ask the agent to run `dot-agent-deck inbox fetch`, or send it a prompt.

On macOS the deck doesn't check any agent's input box yet and leaves Claude Code's and Codex's environment as you set it. OpenCode, Pi and Devin take their messages their own way and need no check. The deck reads Antigravity's input box from its screen, on macOS and Linux, and changes nothing in its environment.

### How the deck checks Claude Code's input box

The deck checks the input box of Claude Code on Linux, any version including pre-release builds, when the deck started it in the pane:

- directly: the command starts with `claude` or a path to it, with no shell syntax such as `;`, `&&`, `|` or a redirection;
- through `env` or `sudo`, or a shell's `-c` script that starts with `claude`, such as `env FOO=1 claude` or `sh -c 'claude --model haiku'`;
- through any other launcher, when its role declares `agent = "claude"`: your own `devbox run` script, `sh my-claude.sh`, `npx claude` or `sh -c 'exec claude --model haiku'`. Naming `claude` later in such a command is not enough ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)).

Below a launcher, the Claude Code running must be the one the command names by path, or the `claude` on `PATH` as the pane starts; a launcher that runs another copy, as a `devbox run` environment with its own Claude Code can, still gets the helper, but its box is not checked. A launcher the deck doesn't know runs Claude Code gets no helper and keeps your environment as you set it. Claude Code typed into a shell pane isn't checked. The deck also needs a directory only you can change for its helper; where it finds none, it checks no Claude Code's box ([Claude Code's input box is never checked](troubleshooting-messages.md#claude-codes-input-box-is-never-checked)). Both clients show the same thing in the same words.

- **What you see.** During a check, the input box disappears for a moment and comes back with what it held. What you type meanwhile reaches Claude Code in order, except for the **keys that wait for the check to end**, listed in this section ([A card says `input held: …`](troubleshooting-messages.md#a-card-says-input-held-)).
- **Keys that wait for the check to end.** These keys, the same with `Alt`, and anything typed after one of them: `Enter`, `Backspace` (not forward `Delete`), `Ctrl+C`, `Ctrl+D`, `Ctrl+U`, `Ctrl+W`, `Ctrl+Z`, `Ctrl+\`, `Ctrl+R`, `Ctrl+V`, `Ctrl+O`, `Ctrl+S` and `Ctrl+Q`. Deleting to the start of the line or the previous word ([Editing an agent's prompt](keyboard-shortcuts.md#editing-an-agents-prompt)) waits too, and so can a paste with a line break or a very long paste. If Claude Code doesn't come back from the check, the keys wait until you restart the agent ([what to do](troubleshooting-messages.md#a-claude-code-agent-can-hold-your-typing-until-it-restarts)); if the agent exits or restarts meanwhile, they are dropped.
- **`Ctrl+C` during a check** does what it always does once the check ends; two presses in one check reach Claude Code back to back, which on an empty box exits it. A `Ctrl+C` just as an editor closes can end the session.
- **When a check opens your editor** (rarely, on a very busy machine), close it as usual; the deck stops checking that agent's box until it restarts. In an editor in the pane, such as vim, what you had typed during the check goes to the editor, so check the text before leaving it. With an editor in its own window, more than about 4 KB typed in the pane without `Enter` can lose its end. A `Ctrl+C`, `Ctrl+Z` or `Ctrl+\` typed while that editor is open isn't sent, nor is what followed it: the desktop tile and the TUI status line say `Input not delivered: your Ctrl+C, Ctrl+Z or Ctrl+\ and what you typed after it, while the deck's check had your editor open; type it again once the editor has closed`.
- **Your editor.** The deck sets `VISUAL` and `EDITOR` to its helper, which is how it checks; `Ctrl+G` still opens your own editor through it. Claude Code's Bash tool, background commands and subagents still see your own `VISUAL` and `EDITOR` (unset where you had them unset), through Claude Code's `CLAUDE_ENV_FILE`; your own `CLAUDE_ENV_FILE` still runs. A program that reads `VISUAL` or `EDITOR` another way gets the helper, which runs your editor.
- **A prompt recalled with Up** can't be checked: the card says `the deck can't check this agent's input box. Check its pane.` until you clear the box.
- **Themes.** The deck reads the box in the `dark`, `light`, `dark-ansi`, `light-ansi` and `dark-daltonized` themes; with another it may not recognise the box and then types nothing.
- **Your temporary directory.** The deck reads a file Claude Code writes under `TMPDIR` (or `/tmp`), only when every directory on that path belongs to you or root, is not group- or other-writable (sticky `/tmp` is fine) and is on local ext4, XFS, Btrfs or tmpfs. If `TMPDIR` fails that, for example one created under `umask 0002`, every check reads the box as not empty and the card says `there may be an unsent draft. Send it or clear it.` ([what to do](troubleshooting-messages.md#claude-codes-empty-input-box-reads-as-a-draft)).
- **After a Claude Code update** that breaks the check (the box stops coming back, or your editor opens unasked), [turn the doorbell off for Claude Code](#turn-the-doorbell-off-for-an-agent); the check goes with it.

#### What stops the check for Claude Code

In each case, once anything is typed into that agent's box, the deck doesn't check it or type into it until the agent restarts, and the card says `the deck can't check this agent's input box. Check its pane.` A prompt hands the agent its messages meanwhile.

- You opened your own editor with `Ctrl+G` in its pane.
- `VISUAL` (or `EDITOR` with `VISUAL` unset) is set again on the way to Claude Code, or `DOT_AGENT_DECK_EDITOR_GEN` is changed or removed: a pane command with arguments, such as `claude --model haiku`, starts through your shell, and zsh reads `~/.zshenv` and fish `config.fish` even then. The deck's other variables there, such as the socket variables in [Remote requirements](remote-requirements.md#daemon-socket-security), are fine.
- A Claude Code settings file's `env` names `VISUAL` or `EDITOR`, sets `HOME`, `CLAUDE_CONFIG_DIR`, `CLAUDE_CODE_REMOTE_SETTINGS_PATH` or any `DOT_AGENT_DECK_` variable; a settings file names a policy helper (`policyHelper` or `policyHelpers`); one can't be read; or its `env` changes while the agent runs. The files: `~/.claude/settings.json`, `~/.claude.json`, the project's `.claude/settings.json` and `.claude/settings.local.json`, `/etc/claude-code`, and `~/.claude/remote-settings.json` (or `~/.claude/state/hybrid-settings.json`). A folder added with `--add-dir` doesn't count.
- `CLAUDE_CODE_REMOTE_SETTINGS_PATH` is set in its environment, or it was started with `--settings` or `--project-config-root`.
- `~/.claude/keybindings.json` binds `Ctrl+G` or the editor action when the agent starts, or `CLAUDE_CONFIG_DIR` is set for it. Changing that file while the agent runs can make a check run your new `Ctrl+G` action once; restart Claude Code from the deck after changing its key bindings.

To have the box checked, set `VISUAL` and `EDITOR` only where an interactive shell reads them (zsh's `~/.zshrc`, or inside `if status is-interactive` in fish's `config.fish`), not in Claude Code's settings files, or start the pane with a bare `claude`; keep `DOT_AGENT_DECK_` variables out of those settings files and `DOT_AGENT_DECK_EDITOR_GEN` out of your shell's start-up file. Where managed settings name a policy helper, send prompts, or turn the doorbell off for Claude Code so messages wait for its next turn.

### How the deck checks Codex's input box

The deck checks the input box of Codex on Linux, any version including pre-release builds such as `0.172.0-alpha.2`, when the deck started it in the pane:

- directly: the command starts with `codex` or a path to it, with no shell syntax;
- through `env` or `sudo`, or a shell's `-c` script that starts with `codex`, such as `env FOO=1 codex` or `sh -c 'codex --model o3'`;
- through any other launcher, when its role declares `agent = "codex"`: your own `devbox run` script, `sh my-codex.sh`, `npx codex`, `devbox run -- codex` or `sh -c 'exec codex'`. That includes an npm-installed Codex whose launcher puts its own `node` first on `PATH`. Naming `codex` later in such a command is not enough ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)).

With Node.js 23.11 or later, a Codex installed with `npm install -g @openai/codex` is checked; one installed with pnpm or bun, or into a project's `node_modules`, usually isn't, so reinstall it with npm. Not checked: a launcher that runs Codex where the deck can't follow, such as `ssh host codex` or `docker run … codex`, and Codex typed into a shell pane. Both clients show the same thing in the same words.

- **When it checks.** Only while Codex shows its empty input box with its grey placeholder. A Codex that hasn't had its first prompt may not be checked (`the deck can't check this agent's input box. Check its pane.` until you send one). While the box shows anything, the card says `there may be an unsent draft. Send it or clear it.`; clear it and the doorbell rings once a check finds it empty.
- **What you see.** The input box can change for a moment and comes back as it was; your typing reaches Codex in order, except as the [`input held` lines](troubleshooting-messages.md#a-card-says-input-held-) say.
- **Your editor.** The deck sets `VISUAL` and `EDITOR` to its helper; `Ctrl+G` still opens your own editor. In a Codex started directly, the commands Codex runs see your own `VISUAL` and `EDITOR` where you set them; where unset, they see the helper, so a command that opens an editor, such as `git commit` without `-m`, fails. Through a launcher they see the helper either way, which runs your editor, or fails when you set none.
- **The `editor` directory.** The deck creates it in Codex's home before starting Codex when there is none ([A Codex agent's card names its `editor` directory](troubleshooting-messages.md#a-codex-agents-card-names-its-editor-directory)). Codex writes a few lines into `config.toml` on its first starts in a new home; the deck expects that.

#### What stops the check for Codex

In each case, once anything is typed into that Codex's box, the deck doesn't check it or type into it until Codex restarts, and the card says `the deck can't check this agent's input box. Check its pane.` A prompt hands the agent its messages meanwhile.

- You opened your own editor with `Ctrl+G`.
- `VISUAL` (or `EDITOR` with `VISUAL` unset) is set again by your shell's start-up file (zsh's `~/.zshenv`, fish's `config.fish`) or a launcher such as `VISUAL=nvim codex`, or one of them changes or removes `DOT_AGENT_DECK_EDITOR_GEN`.
- Codex's `.env` (`~/.codex/.env`, or in `CODEX_HOME`) mentions `VISUAL`, `EDITOR` or a `DOT_AGENT_DECK_` variable, sets `HOME`, `CODEX_HOME` or `TMPDIR`, can't be read, or changes while Codex runs.
- A settings file (`config.toml`, a profile, the project's `.codex/config.toml`) changes while Codex runs. A project `.codex/config.toml` that sets key bindings isn't checked at all.
- A launcher passes a profile, `-c` options under `tui`, `profile` or `profiles`, `otel` or `shell_environment_policy` options beyond the deck's own, or starts Codex in another directory. Other `-c` options, such as `-c model_reasoning_effort=high`, are fine.
- The folder on Codex's status line (for example `gpt-5.5 medium · ~/code/project`) names another folder than the one the pane started Codex in, after `/cd`, `/worktree` or `/resume`, even if you move back. Close the pane and start Codex in the new folder, or send prompts.
- Codex's home (`~/.codex`, or `CODEX_HOME`) is inside a folder Codex's sandbox may write to: the folder the pane starts it in, a `sandbox_workspace_write.writable_roots` entry (in `config.toml`, a profile, the project's `.codex/config.toml` or a `-c` option), an `--add-dir` folder, or `/tmp` or your `TMPDIR` (a folder's own `.codex` doesn't count), with any `--sandbox` mode (and for `/tmp`, with `exclude_slash_tmp`). For a folder a permissions profile (`default_permissions`) makes writable, Codex instead shows `Failed to open editor: editor exited with status exit status: 1` at each check and the card keeps saying `there may be an unsent draft. Send it or clear it.` Move `CODEX_HOME` out of those folders, or turn the doorbell off for Codex.

While the deck can't read the folder on the status line, it doesn't check either, and checks again once it can: the status line omits the folder (`tui.status_line`), the pane is too narrow and Codex cuts it with `…` (widen the pane), the folder name has a two-column character, or a sibling folder is named like it followed by ` · ` while something follows the folder.

To have the box checked, set `VISUAL` and `EDITOR` only where an interactive shell reads them (zsh's `~/.zshrc`, or inside `if status is-interactive` in fish's `config.fish`), not in a launcher or Codex's `.env`; keep `DOT_AGENT_DECK_` variables out of the `.env` and `DOT_AGENT_DECK_EDITOR_GEN` out of start-up files and launchers.

## Turn the doorbell off for an agent

The deck types the doorbell into every release of Claude Code, Codex and Antigravity, pre-release builds (such as `-beta.1` or `-alpha.1`) included, and checks Claude Code's and Codex's input boxes the same way. If an update makes the doorbell misbehave (the line lands somewhere it shouldn't, Enter isn't taken, the input box flickers, or your editor opens on its own), turn it off for that agent until a deck release fixes it:

```sh
dot-agent-deck config set doorbell.claude false
dot-agent-deck config set doorbell.codex false
dot-agent-deck config set doorbell.antigravity false
```

- **Use the config key**, which works with the desktop app: the daemon reads it each time it starts an agent. Set it back to `true` to turn the doorbell on again.
- **Environment variables** `DOT_AGENT_DECK_DOORBELL_CLAUDE=0`, `DOT_AGENT_DECK_DOORBELL_CODEX=0` or `DOT_AGENT_DECK_DOORBELL_ANTIGRAVITY=0` win over the config file, but only in the daemon's own environment when it starts: a running daemon, or one the desktop app started after you opened it from the Dock, Finder or an application menu, does not see a variable you set in a shell ([Configuration](configuration.md#turn-the-doorbell-off-for-claude-code-codex-or-antigravity)).
- **A daemon service:** `daemon install` saves these three variables from the installing shell on Linux and macOS; a running service uses a changed environment from its next start (on macOS, the next login). Reinstall with the variables unset to remove saved overrides before relying on the config keys ([Run the Daemon as a Service](daemon-service.md#what-the-service-changes)).
- The setting applies to agents started after you change it, so restart the agent from the deck once it has taken its messages.

With the doorbell off, the deck types nothing into that agent and doesn't check its input box, and Claude Code or Codex gets your own `VISUAL` and `EDITOR`. Its messages still arrive through its own wake-up and hooks; when nothing else delivers them, the desktop tile and the TUI card say `waiting for the agent to fetch it. Send it a prompt.`, and a prompt you send it, in either client, hands it the messages at that turn. Please report what you saw, with the agent's version, so the deck can be fixed.

## Inspect delivery

Run `dot-agent-deck daemon status` in your terminal to see **INBOX** and **WAKE**:

- **INBOX** `2q 1f` means two queued messages and one taken but not acknowledged; a dash means none pending.
- **WAKE** reads `native`, `turn-end`, `doorbell` or `none`. `none` means nothing currently delivers a new message until the agent is sent a prompt: there is no native wake, and the deck won't ring the doorbell, because the agent hasn't reported an idle moment, the deck doesn't type into that agent, or you turned its doorbell off.

Inside the recipient's deck pane, `dot-agent-deck inbox list` shows its messages and states, including recent delivered and undeliverable ones while retained. An orchestrator can add `--all` to inspect its orchestration's inboxes, and any agent can use `--json`. `dot-agent-deck inbox fetch` reads and acknowledges the waiting messages, so use `list` when you only want to look. These commands work for agents in either client.

Delivery history is temporary: older entries and message bodies expire, and closing a pane removes its history. Keep task results in your project files or saved reports. Long subjects are shortened in the inbox listing and card labels.

## Setting the delivery variables

Delivery normally needs no timing settings. The waiting-for-input notice is configurable in [Idle Workers & Notifications](idle-workers-and-notifications.md#tune-or-turn-off-the-other-reports). Daemon settings must be present when the daemon starts; a variable on a later client command does not change a running daemon. See [Configuration](configuration-environment.md#daemon-behaviour).
