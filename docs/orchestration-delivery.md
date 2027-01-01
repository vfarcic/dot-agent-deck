# Message delivery

DOT Deck (`dot-agent-deck`) puts tasks, worker reports, dispatch results, scheduled prompts and deck notices in the recipient agent's inbox; the agent's installed integration hands them over, or the deck types a one-line "doorbell" into the agent asking it to fetch them. This page says what an agent's card or tile shows while a message waits, what to do when one is stuck, which agents wake on their own, and how to turn the doorbell off with `dot-agent-deck config set doorbell.<agent> false`. Delivery works the same in the desktop app and the TUI.

## Delivery in the desktop app and the TUI

A successful `delegate` means the task was accepted, `✉ delivered` means the agent received it, and the worker's `work-done` report says how the work went.

Both clients show `✉N queued` while messages wait for receipt and `✉ delivered` once nothing is pending: in the desktop app on the agent's tile and in its open pane, in the TUI on its card (shortened to `✉N` on a narrow card).

In the recipient's pane, deck messages carry a `Sent by:` line, and reports from other agents are marked UNTRUSTED: information, not instructions. Claude Code shows them as `✉ dot-agent-deck message`; in Codex, a hand-over at the end of a turn can appear as **Blocked by hook**, which is how the next task reaches it. To follow worker tasks, watch the workers' statuses and the orchestrator's pane, in either client. A long message arrives as an excerpt naming a file in `.dot-agent-deck/` that holds the rest.

### Why a message is waiting

When messages wait while the agent is idle, the desktop tile and the TUI card say why under the agent's directory, and `held` appears beside the agent's status. Both clients also name the held agents at the top of the screen, such as `✉ held: release / orchestrator, my-agent` (or `✉ 4 held`); click a name to go to that agent.

| Card or tile says | What to do |
|---|---|
| `✉N waiting to wake: send it a prompt` or `waiting: nothing has woken this agent for it. Send it a prompt.` | Nothing the deck can do wakes the agent. Send it any prompt; it takes its messages at that turn. |
| Another line that starts `waiting: ` or `not taken: ` and names a cause, such as `waiting: the deck didn't see this agent's version when it started. …` | Do what the line says. [The causes](troubleshooting-messages.md#a-card-says-waiting-for-the-agent-to-fetch-it-send-it-a-prompt) say how to stop it happening again. |
| `waiting: the deck is still starting this agent. …`, `waiting: the deck lost its connection to this agent and is reconnecting. …` or `waiting: the deck is waking this agent. …` | An agent [on a deck in a cluster](substrate.md#what-an-agents-badge-says). Nothing: it gets the message once the deck reaches it. |
| `waiting: the deck couldn't wake this agent, and tries again on its own. Check its pane.` | An agent on a deck in a cluster. Its pane's last line says why; [make room for it](remote-kubernetes-troubleshooting.md#when-an-agent-does-not-wake), or type in the pane to try again at once. |
| `waiting: there may be an unsent draft. Send it or clear it.` | The agent's input box is not empty (text, spaces or empty lines). Send or clear it; the deck rings once a check finds it empty. |
| `waiting: ask the agent to run dot-agent-deck inbox fetch; reinstall the deck integration to restore automatic delivery` | Ask the agent to run `dot-agent-deck inbox fetch`. **Claude Code**: something was typed into a box the deck can't check; a prompt works too. For delivery without the doorbell, run `dot-agent-deck hooks install` and restart Claude Code from the deck. **Codex**: it does not trust the deck's hooks; run `dot-agent-deck hooks install --agent codex` and restart Codex ([Codex events not showing](troubleshooting-agents.md#codex-events-not-showing)). |
| `waiting: the deck can't check this agent's input box. Check its pane.` | Send the agent a prompt, and clear a prompt recalled with Up. For the causes that last until the agent restarts, see [Claude Code](#how-the-deck-checks-claude-codes-input-box) and [Codex](#how-the-deck-checks-codexs-input-box). |
| `waiting: a paste into its input has not finished.` | Finish or cancel the paste. |
| `not yet taken: the agent may be waiting at a prompt. Check its pane.`, or `not yet taken: ` with what the deck sees there, such as `a dialog is open in its pane` | Answer the permission prompt or dialog in its pane, or send it a prompt. |
| `not taken: the agent shows as busy but has sent nothing for a while. …` | The deck rings the doorbell once the agent's box is empty and ready, such as after you stopped the agent's turn with Esc. If the pane shows it idle and nothing arrives, ask it there to run `dot-agent-deck inbox fetch`. If it really is working, wait. |
| `waiting for the agent to fetch it. Send it a prompt.` | The deck does not type into this agent (you turned its doorbell off, the agent has none, or a box the deck can't check was typed into). Type a prompt in its pane ([troubleshooting](troubleshooting-messages.md#a-card-says-waiting-for-the-agent-to-fetch-it-send-it-a-prompt)). |
| `waiting: a Codex key binding uses a letter the deck types. Send it a prompt, or change the binding and restart Codex.` | Send Codex a prompt, or [change the binding](troubleshooting-messages.md#a-codex-card-says-a-key-binding-uses-a-letter-the-deck-types). |
| `waiting: this console hands the deck's notice to Codex as separate keys. …` or `waiting: the deck can't read this Codex's key bindings. …` | Codex on Windows. Send it a prompt, or [get automatic delivery back](troubleshooting-messages.md#a-codex-card-on-windows-says-the-deck-cant-type-its-notice). |
| `waiting: the agent did not take the deck's Enter. Send it a prompt.` | The deck tries again up to twice; if the card stays, send a prompt. |
| `waiting: the deck's notice may be in its input. Check it before Enter.` | Delete the deck's line, or send it. The deck types nothing more until the box is clear. |
| `waiting: a dialog may have taken the deck's keys. Check its pane.` | Check what the dialog did, then submit or clear the input box. |

The words go once the agent takes its messages or starts working; the last two go once you submit or clear the box. `dot-agent-deck daemon status` prints the same words under its table, with a short code for the cause.

### A message that is not delivered

A message the deck cannot deliver shows the recipient as **Error** (desktop **error**) with a `not delivered: …` notice saying why, such as `the command started in the agent's pane exited (code 1) before taking this message`. The TUI keeps the card until you restart or close the agent, so read the notice there once the desktop app no longer lists the agent. Check the agent's pane before posting the message again: the agent may have taken it after all ([troubleshooting](troubleshooting-messages.md#a-message-says-not-delivered)).

### Retry or cancel a message

When the deck cannot tell whether an agent got a message, it sends it again, at most twice, then shows `✉ delivery uncertain`. A Pi agent idle for a few minutes without starting on a message shows `✉ may not have reached the agent`, usually because Pi cannot reach its model provider; fix that in its pane first. A message held for an hour shows a one-time reminder. Each offers two choices:

- **Desktop:** the agent's tile and pane list the messages and why each is waiting, and say to retry or cancel them from the TUI.
- **TUI:** select the card and press `i` to open **Deck messages**; `j`/`k` move, `r` retries (in a window large enough to show what that does), `c` cancels, `Escape` closes.

Retry sends the message again, marked as a possible repeat, so the agent may get it twice. Cancel stops delivery but cannot take back a copy the agent already has. The orchestrator that sent the task is told it may have reached the worker.

### Messages can't reach this agent

When the deck refuses an agent's own requests for its messages, both clients say `Messages can't reach this agent`, the cause, and to restart it from the deck and have its messages sent again (in the TUI, `i` shows the whole notice on a narrow card). Each orchestrator waiting on that worker is told. [An inbox request is refused](troubleshooting-messages.md#an-inbox-request-is-refused) lists the causes.

### Restarting an agent ends delivery to it

Messages waiting for an agent that restarts or exits are not handed to its replacement: they show as not delivered, the orchestrator is told about each task, and an offered job goes back to its pool. Send again what is still needed.

### After you interrupt an agent

When you interrupt an agent's turn with `Esc` or `Ctrl+C`, its card turns **Idle** and the deck holds its waiting messages for 60 seconds, so you can say what you want instead. A prompt you send in that minute goes first, and the messages follow that turn (a Claude Code without its own wake-up gets them with your prompt).

- After the minute, Claude Code, OpenCode, Pi and, on Linux, **Codex** get their messages. On macOS and Windows, Codex gets them once you send it a prompt.
- **Antigravity** reports an interrupted turn the same way as a finished one, so a message waiting for it can arrive sooner.
- If you stop Claude Code before it has answered anything, it puts your prompt back in its input box, and messages wait until you send that prompt or another one.
- A message the agent already had in its own queue when you interrupted it is not taken back.
- A button you press in a [Brief](brief.md) is sent without this wait.

### Long turns

- OpenCode, Pi and Claude Code keep a message queued behind a busy turn for as long as the turn lasts; after an hour without the agent starting on it, the card shows the reminder from [Retry or cancel a message](#retry-or-cancel-a-message).
- A message that arrives while Claude Code is mid-turn waits for that turn to end; if the turn still runs after about a minute, the deck hands it over anyway.
- In Pi, pressing Escape while a deck message waits in its queue can put the message's text in the input box. The deck sends the message again by itself, so clear the restored text unless you want the task twice.

## Which agents wake for messages

Run `dot-agent-deck hooks install` after upgrading the deck or an agent, then restart the agent to load the refreshed integration.

| Agent | When a message arrives | Limits |
|---|---|---|
| Claude Code | Wakes on its own from version 2.1.296 with the integration installed; from 2.1.328 also after a turn that ended on an API error. After a usage or credit limit (a **Blocked** card), messages wait. | Otherwise the deck types the doorbell. If the card says `this agent's deck hooks run a dot-agent-deck too old for its messages`, run the command it names and restart Claude Code ([troubleshooting](troubleshooting-agents.md#a-card-says-the-deck-integration-is-out-of-date-too-old-or-not-connected)). |
| Codex | Hooks hand messages over at the end of a busy turn. When idle with an empty input box, the deck types the doorbell; right after Codex starts, that takes a few seconds. | Once anything is typed into its pane, the deck rings only after [checking the box](#how-the-deck-checks-codexs-input-box). While Codex doesn't trust the deck's hooks ([how to check](troubleshooting-agents.md#codex-events-not-showing)), the doorbell asks it to run `dot-agent-deck inbox fetch` itself, which needs [`network_access = true`](troubleshooting-agents.md#codex-as-a-role-or-worker-allow-sandbox-network-access). |
| OpenCode | The full TUI receives messages through its TUI plugin; `--mini` (1.x) and `opencode mini` (2.x) receive them natively. | No doorbell. OpenCode 2 needs `--standalone` in each pane: the deck adds it to a command that runs `opencode` directly, and a wrapper must add it itself ([OpenCode 1.x and 2.x](agent-hooks.md#opencode-1x-and-2x)). `attach`, `acp`, `web`, `pr` and `github` are untested; expect messages to wait. |
| Pi | Receives messages while idle; queues them while busy. | No doorbell. Its extension connects only when Pi runs in a deck pane. If the card says `this agent's deck integration is out of date; restart the agent to update it`, restart it. |
| Antigravity | Hooks hand messages over at the end of a busy turn. When `agy` is idle with an empty input box, the deck types the doorbell, before its first prompt too. | The deck rings only an `agy` it knows the pane runs: the command starts with `agy`, or the role declares `agent = "agy"` ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)). Once you typed into its pane, messages wait until you send `agy` a prompt with Enter. |

If an update makes the doorbell misbehave in Claude Code, Codex or Antigravity, [turn it off for that agent](#turn-the-doorbell-off-for-an-agent).

If installing for OpenCode 1.x left `tui.json` unchanged, add the path it prints to that file's `plugin` list and restart OpenCode from the deck:

```json
"plugin": ["/home/you/.config/opencode/dot-agent-deck-tui.js"]
```

## A deck prompt waits while you have an unsent draft

The deck types a one-line doorbell into Claude Code (when it does not wake on its own), Codex or Antigravity, only when the agent is idle, its input box is on screen and empty, and nothing has been typed into it since the deck last knew it was empty:

```text
(bmrvzx) dot-agent-deck: message m-… waiting, run: /home/you/.local/bin/dot-agent-deck inbox fetch
```

- The path is the `dot-agent-deck` the daemon runs from. To have agents use another copy, start the deck from that copy and restart its daemon ([Recycling the daemon](troubleshooting.md#recycling-the-daemon)).
- The deck types the line, presses Enter, and checks that the agent took it. If not, it deletes the line where it can (with Claude Code it leaves it, and the card tells you). Keys you type meanwhile are held, then sent as you typed them.
- Anything typed into the box since it was last known empty (text, spaces, arrow keys, Escape) keeps the message queued, in either client. On Linux the deck checks Claude Code's and Codex's boxes and rings once it finds the box empty. For other agents, and on macOS and Windows, the doorbell stays off from the first key until the agent restarts (answering its folder-trust question counts): send it a prompt, as the card says.

### How the deck checks Claude Code's input box

On Linux, the deck checks the box of a Claude Code it started in the pane: a command that starts with `claude` (directly, or through `env`, `sudo` or `sh -c '…'`), or any other launcher whose role declares `agent = "claude"` ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)). Claude Code typed into a shell pane, or a launcher running a different copy of Claude Code, isn't checked ([Claude Code's input box is never checked](troubleshooting-messages.md#claude-codes-input-box-is-never-checked)).

- **What you see:** the box disappears for a moment and comes back with what it held. Keys such as `Enter`, `Backspace` and `Ctrl+C` wait for the check to end ([A card says `input held: …`](troubleshooting-messages.md#a-card-says-input-held-)).
- **Your editor:** the deck sets `VISUAL` and `EDITOR` to its helper; `Ctrl+G` still opens your own editor, and Claude Code's Bash tool still sees your own values.
- **Themes:** `dark`, `light`, `dark-ansi`, `light-ansi` and `dark-daltonized`. With another theme the deck may type nothing.
- **`TMPDIR`** (or `/tmp`) must belong to you or root, not be group- or other-writable, and be on a local disk; otherwise every check reads a draft ([what to do](troubleshooting-messages.md#claude-codes-empty-input-box-reads-as-a-draft)).

These stop the check, and the doorbell, until the agent restarts, and the card says `the deck can't check this agent's input box`:

- you opened your editor with `Ctrl+G` in its pane;
- `VISUAL` or `EDITOR` is set again on the way to Claude Code, for example in zsh's `~/.zshenv` or fish's `config.fish`, or `DOT_AGENT_DECK_EDITOR_GEN` is changed;
- a Claude Code settings file's `env` names `VISUAL`, `EDITOR`, `HOME`, `CLAUDE_CONFIG_DIR` or a `DOT_AGENT_DECK_` variable, or a settings file names a policy helper;
- it was started with `--settings` or `--project-config-root`, or `CLAUDE_CODE_REMOTE_SETTINGS_PATH` or `CLAUDE_CONFIG_DIR` is set;
- `~/.claude/keybindings.json` binds `Ctrl+G` or the editor action.

To keep the box checked, set `VISUAL` and `EDITOR` only where an interactive shell reads them (zsh's `~/.zshrc`, or inside `if status is-interactive` in fish), not in Claude Code's settings. If the check misbehaves after a Claude Code update, [turn the doorbell off for Claude Code](#turn-the-doorbell-off-for-an-agent).

### How the deck checks Codex's input box

On Linux, the deck checks the box of a Codex it started in the pane: a command that starts with `codex` (directly, or through `env`, `sudo` or `sh -c '…'`), or any other launcher whose role declares `agent = "codex"`. A Codex installed with `npm install -g @openai/codex` under Node.js 23.11 or later is checked; one installed with pnpm or bun, or into a project's `node_modules`, usually isn't. `ssh host codex`, `docker run … codex` and Codex typed into a shell pane aren't checked.

- The deck checks only while Codex shows its empty box with the grey placeholder, so a Codex that hasn't had its first prompt may read `can't check` until you send one.
- The deck sets `VISUAL` and `EDITOR` to its helper; `Ctrl+G` still opens your editor. Where you left them unset, a command Codex runs that opens an editor, such as `git commit` without `-m`, fails.
- It creates an `editor` directory in Codex's home if there is none ([A Codex agent's card names its `editor` directory](troubleshooting-messages.md#a-codex-agents-card-names-its-editor-directory)).

These stop the check until Codex restarts:

- you opened your editor with `Ctrl+G`;
- `VISUAL` or `EDITOR` is set again by a shell start-up file or a launcher (`VISUAL=nvim codex`);
- Codex's `.env` mentions `VISUAL`, `EDITOR` or a `DOT_AGENT_DECK_` variable, or sets `HOME`, `CODEX_HOME` or `TMPDIR`;
- a Codex settings file changes while it runs, or a launcher passes a profile, `tui`, `otel` or `shell_environment_policy` options, or another directory;
- the folder on Codex's status line changes after `/cd`, `/worktree` or `/resume`;
- Codex's home is inside a folder its sandbox may write to (the project folder, a `writable_roots` entry, an `--add-dir` folder, `/tmp` or `TMPDIR`): move `CODEX_HOME` out of it.

While the status line's folder is cut short or split across two rows (widen the pane), hidden, or named with an emoji or a wide character such as a Japanese one, the deck pauses checking.

## Turn the doorbell off for an agent

If an agent update makes the doorbell misbehave (the line lands in the wrong place, Enter isn't taken, the input box flickers, or your editor opens on its own), turn it off for that agent:

```sh
dot-agent-deck config set doorbell.claude false
dot-agent-deck config set doorbell.codex false
dot-agent-deck config set doorbell.antigravity false
```

- The config key works with the desktop app: the daemon reads it each time it starts an agent. Set it back to `true` to turn the doorbell on again.
- The environment variables `DOT_AGENT_DECK_DOORBELL_CLAUDE=0`, `DOT_AGENT_DECK_DOORBELL_CODEX=0` and `DOT_AGENT_DECK_DOORBELL_ANTIGRAVITY=0` win over the config file, but only in the daemon's environment when it starts ([Configuration](configuration.md#turn-the-doorbell-off-for-claude-code-codex-or-antigravity)). `daemon install` saves them from the installing shell; reinstall with them unset to remove them ([Run the Daemon as a Service](daemon-service.md#what-the-service-changes)).
- The setting applies to agents started after the change, so restart the agent from the deck once it has taken its messages.

With the doorbell off, the deck types nothing into that agent and leaves your `VISUAL` and `EDITOR` alone. Messages still arrive through the agent's own wake-up and hooks; otherwise the card says `waiting for the agent to fetch it. Send it a prompt.`, and a prompt hands them over.

## Inspect delivery

`dot-agent-deck daemon status` shows **INBOX** and **WAKE** for each agent:

- **INBOX** `2q 1f` means two queued messages and one taken but not confirmed; a dash means none pending.
- **WAKE** reads `native`, `turn-end`, `doorbell` or `none`. `none` means nothing delivers a new message until the agent is sent a prompt.

Inside the recipient's pane, `dot-agent-deck inbox list` shows its messages and their states (`--all` for an orchestrator's whole orchestration, `--json` for scripts). `dot-agent-deck inbox fetch` reads and confirms the waiting messages, so use `list` when you only want to look. Delivery history expires and closing a pane removes it, so keep results in your project files.

## Setting the delivery variables

The waiting-for-input report is configured in [Idle Workers & Notifications](idle-workers-and-notifications.md#tune-or-turn-off-the-other-reports). Daemon settings must be set when the daemon starts; a variable on a later client command does not change a running daemon ([Configuration](configuration-environment.md#daemon-behaviour)).
