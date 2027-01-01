# Troubleshooting agent input and messages

This page covers what reaches an agent's input box in DOT Deck (`dot-agent-deck`): the keys you type into its prompt, and the deck messages (delegated tasks, notices, replies) the deck hands it. When a message waits, `dot-agent-deck daemon status` shows the agent's INBOX and WAKE, and asking the agent to run `dot-agent-deck inbox fetch` in its pane hands it what is waiting. Each entry applies to the desktop app and the TUI unless it names one client.

How delivery works is in [Message delivery](orchestration-delivery.md). Hooks and status are in [Troubleshooting agents, hooks and status](troubleshooting-agents.md); `delegate`, `work-done` and `dispatch` errors are in [Troubleshooting orchestrations and schedules](troubleshooting-orchestration.md).

## Typing into an agent's prompt

### Shift+Enter or Ctrl+Enter Sends the Message

In an agent's pane, in the [desktop app](desktop/index.md) or the TUI, **Shift+Enter** and **Ctrl+J** insert a new line and **Enter** sends, as when you run the agent directly (checked for Claude Code, OpenCode, Codex and Pi, not Antigravity). **Ctrl+Enter** reaches the agent as itself: Claude Code sends the message, OpenCode inserts a new line, and Codex and Pi do nothing. For a new line, use Shift+Enter or Ctrl+J.

The desktop app needs no setup. The TUI asks the terminal for the enhanced ("kitty") keyboard protocol, so a terminal that supports it needs no setup either. If Shift+Enter still sends the message in the TUI:

- **You run the deck inside tmux**, which usually does not report the protocol, so Shift+Enter arrives as Enter. Run the deck outside tmux, or add `set -s extended-keys always` and `set -s extended-keys-format csi-u` to `~/.tmux.conf`.
- **Your terminal lacks the protocol.** Bind Shift+Enter to the CSI u sequence yourself; in Ghostty, `keybind = shift+enter=csi:13;2u`.

### An editing shortcut does nothing in an agent's prompt

`Home`, `End`, `⌘←`, `⌘→`, `Ctrl+←`, `Ctrl+→`, `⌥←`, `⌥→`, `⌘⌫`, `Ctrl+Backspace`, `⌥⌫`, `Ctrl+Delete` and `⌥⌦` work in both clients on every platform ([Editing an agent's prompt](keyboard-shortcuts.md#editing-an-agents-prompt)). If one does nothing, or acts on one character instead of a word or line:

- **Your system keeps the key**: macOS switches Spaces on `Ctrl+←`/`Ctrl+→`, and Windows and Linux desktops arrange windows on Super with an arrow. Use `Home`, `End` or the `⌥` chords.
- **Desktop app on Linux:** the app cannot see Super, so `Super+←` arrives as `←`. Use `Home` and `End`.
- **TUI:** iTerm2 switches tabs on `⌘←`/`⌘→`, and a terminal without the enhanced protocol (GNOME Terminal, Konsole, anything in tmux) sends `Ctrl+Backspace` as a backspace ([what to set](keyboard-shortcuts.md#in-the-tui-what-your-terminal-passes-on)).
- **An older deck or desktop app:** upgrade.

**Check it worked:** type a few words without sending and press `Ctrl+Backspace` or `⌥⌫`; the last word disappears.

### A card says `input held: …`

*Applies on Linux, to Claude Code and Codex the deck checks ([Claude Code](orchestration-delivery.md#how-the-deck-checks-claude-codes-input-box), [Codex](orchestration-delivery.md#how-the-deck-checks-codexs-input-box)). macOS shows none of these lines.*

While the deck checks that an agent's input box is empty, it holds what you type into that pane, and passes it on when the check ends. A long check shows one of these on the desktop tile and the TUI card:

| The card says | What to do |
| --- | --- |
| `input held: the deck is checking the input box; what you typed or answered will appear in a moment` | Nothing. |
| `input held: the agent hasn't opened the deck's check yet; …` | Wait; if it stays, see [A Claude Code agent can hold your typing until it restarts](#a-claude-code-agent-can-hold-your-typing-until-it-restarts). |
| `input held: the agent hasn't come back from the deck's check; …` | Wait; if it stays, see the [Claude Code](#a-claude-code-agent-can-hold-your-typing-until-it-restarts) and [Codex](#a-codex-agent-can-hold-your-typing-until-it-is-replaced) entries. |
| `input held: the agent didn't open the editor for your Ctrl+G; …` | Look at the agent's pane. |
| `input held: too much typing is waiting; the rest is paused` | Stop typing until it clears. |

**To get a stuck pane back, close it and start the agent again**: in the desktop app, the stop control on the agent's row, then **Close agent**; in the TUI, `Ctrl+D`, then `Ctrl+W`, **Close**. What was held is discarded, so type it again.

**After a check opened your editor, `Ctrl+G` stops working until the agent restarts**: the deck says `Input not delivered: your Ctrl+G and what you typed after it; the deck passes no more Ctrl+G to this agent until it restarts`, and also stops typing its messages into that box. In emacs or nano inside the pane, leave with `C-x C-c` or `Ctrl+X`. With a GUI editor in its own window, what you type in the pane meanwhile reaches Claude Code afterwards; Codex discards it.

**When the agent is replaced while something is held**, as a `clear = true` worker taking its next task, the new agent's card says `not delivered: your held typing; restarting the agent discarded it. Type it again if you still need it.` until you type into the pane.

#### A Codex agent can hold your typing until it is replaced

Rarely, a Codex card keeps saying `input held: the agent hasn't come back from the deck's check; …` and everything you type, `Ctrl+C` included, waits. Close the pane, start the agent again, and retype.

#### A Claude Code agent can hold your typing until it restarts

Rarely, on a very busy machine, a Claude Code card keeps saying `input held: the agent hasn't opened the deck's check yet; …` (everything you type waits) or `… hasn't come back from the deck's check; …` (letters appear, but `Enter`, `Backspace`, `Ctrl+C` and the other [keys that wait for a check](orchestration-delivery.md#how-the-deck-checks-claude-codes-input-box) do nothing). The check has no time limit. Close the pane, start the agent again, and retype.

### Claude Code's input box is never checked

A Claude Code agent on Linux that shows `waiting: ask the agent to run dot-agent-deck inbox fetch; …` once you typed into it may have nowhere safe for the deck's helper. The deck keeps it in `editor` under its state directory (`~/.local/state/dot-agent-deck`, or `XDG_STATE_HOME`/`DOT_AGENT_DECK_STATE_DIR`) or under `$XDG_RUNTIME_DIR/dot-agent-deck`, and uses a place only if no directory on its path is writable by group or others (sticky directories are fine). A `umask 0002` (Debian and Ubuntu's default) often leaves `~/.local` group-writable. The deck log says `editor helper root passed over: its path isn't trusted`.

Run `chmod go-w ~/.local ~/.local/state`, then start the agents again. If the log says `editor helper instance not made` (`Io(Some(28))` is no space left), free space in `$XDG_RUNTIME_DIR` (`df -h "$XDG_RUNTIME_DIR"`); the daemon retries a minute later.

### Claude Code's empty input box reads as a draft

If a Claude Code card keeps saying `waiting: there may be an unsent draft. Send it or clear it.` while its box is empty, the deck is refusing the file Claude Code writes under `TMPDIR` (or `/tmp`) in `claude-<your user id>`. It reads it only when no directory on that path is writable by group or others (sticky `/tmp` is fine) and it is on local ext4, XFS, Btrfs or tmpfs. Check with `ls -ld` along `$TMPDIR` and fix with `chmod go-w "$TMPDIR"`, or start the agent with `TMPDIR` unset or private, then restart it. Meanwhile a prompt hands the agent its messages.

### A Codex agent's card names its `editor` directory

The deck reads what Codex writes into `editor` in Codex's home (`~/.codex` or `CODEX_HOME`), under the same rules, and creates it, private, when missing. A Codex that created it under `umask 0002` leaves it group-writable, and the card says `waiting: the deck can't check this agent's input box: others can write to “/home/you/.codex/editor”, a directory you own. …`. Run the command the [deck log](troubleshooting.md#enabling-debug-logs)'s `codex editor directory held` line gives (for example `chmod g-w '/home/you/.codex/editor'`), then restart the agent. A `codex editor directory not created` line means `~/.codex` or a directory above it is writable by others: `chmod go-w ~/.codex`, or point `CODEX_HOME` at a private directory.

## Deck messages

### A message says not delivered

The desktop tile shows **error** and the TUI card **Error**, with a `not delivered: …` line. Once the desktop app no longer lists the agent, the TUI card still shows it until you restart or close the agent. The deck stopped trying; the agent may still have the message, so look at its pane before posting again. `dot-agent-deck inbox list` in the recipient's pane shows delivery states.

When the pane ended first, the line says how: `the command started in the agent's pane exited (code N)` (an agent it started in the background may still run), `the deck's connection to the agent's pane ended` (stop a leftover agent yourself), `the agent's pane was replaced`, `the pane was closed`, or `the agent's pane ended` (a new agent failed to start).

Refresh the integration with `dot-agent-deck hooks install` on the agent's machine, restart the agent, and have the orchestrator delegate the task again. `dot-agent-deck pane restart` cancels a worker's waiting tasks without telling the orchestrator.

### A message says delivery uncertain

For Claude Code, OpenCode and Pi: the deck lost track of whether the agent got the message. Look at the pane, then **Retry** if the agent never saw it or **Cancel** if it is working on it (from the TUI: `i` on the card, then `r` or `c`; the desktop app lists the message but has no buttons for it). If `r` says `make the window taller to see what Retry does` or `make the window wider to see what Retry does`, enlarge the window. A message out of attempts offers only Cancel ([Retry or cancel a message](orchestration-delivery.md#retry-or-cancel-a-message)).

### A card says a message may not have reached the agent

`✉ may not have reached the agent` is Pi-only: Pi has idled for a few minutes without starting on a message, usually because it could not start a turn (for example, no credentials for its model provider). Fix the error in its pane, then **Retry** (`r`) to send it again or **Cancel** (`c`).

### A card says messages may repeat or deck messages are paused

- `messages may repeat: the deck cannot record message receipts for this agent (…)` — the state directory is full or unwritable. Fix it and restart the agent; when the reason says `the receipt spool could not start`, restart the deck itself.
- `deck messages paused: N delivered messages still wait for proof that older copies cannot run; restart the agent to clear them` — common after cancelled messages in a long OpenCode session. Restart the agent; its waiting messages show as not delivered, and orchestrators are told so they can delegate again.

### Claude Code shows an error from the deck's hook

The hook's error starts with `dot-agent-deck:`; it took no new message and the messages stay waiting.

| The error says | What to do |
| --- | --- |
| `the deck daemon did not answer in time whether it serves message receipts, …` or `the deck daemon did not answer in time …, so this hook did not confirm to it that the message in this prompt was received, …` | Once is harmless (a busy deck). If it repeats, make the daemon and the hooks the same release (below). |
| `the deck daemon did not confirm that it serves message receipts, so no message was taken` (or `… so this hook did not confirm to it that the message in this prompt was received`) | The daemon is older than the hooks: restart it on the newer release, or run `dot-agent-deck hooks install --agent claude-code` with the daemon's release and restart the agent. |
| `the connection to the deck daemon was lost before it answered whether it serves message receipts` | The daemon stopped or restarted. Check `dot-agent-deck daemon status`; if it keeps happening, restart the agent. |
| `the deck socket refused this hook access` | Another user's deck or permissions: point `DOT_AGENT_DECK_SOCKET` / `DOT_AGENT_DECK_ATTACH_SOCKET` at your own deck or unset them, then restart the agent. |

Restarting the agent alone does not change its hooks; `hooks install` does.

### Codex's deck hook or `inbox fetch` shows an error

Codex may not show its hook's error, so ask the agent to run `dot-agent-deck inbox fetch` and show you the output:

- `Could not fetch messages: the deck daemon did not confirm that it can hand them to this dot-agent-deck inbox fetch, so no message was taken and they stay waiting` — the daemon is older than the agent's `dot-agent-deck`. [Recycle the daemon](troubleshooting.md#recycling-the-daemon) on the newer release, or run the daemon's `dot-agent-deck`.
- `Could not fetch messages: the deck daemon did not answer in time whether it can hand them to this dot-agent-deck inbox fetch` — run it again; if it repeats, same fix.
- `Could not fetch messages: the deck daemon did not answer this fetch in time`, `the connection to the deck daemon was lost after this fetch was sent`, `Could not print every message` or `none of them was printed` — nothing to do; the deck offers the messages again, marked as possible repeats.
- `The deck refused to fetch messages: this dot-agent-deck is older than the deck daemon and can no longer take messages, so none was taken and they stay waiting` — upgrade the `dot-agent-deck` on the agent's `PATH`.
- From Codex's hook, `did not confirm that it serves message receipts` or `did not answer in time` — restart the daemon on the hooks' release, or run `dot-agent-deck hooks install --agent codex` with the daemon's release, then restart the agent.

### An agent finishes an interrupted request before a delegated task

After you interrupt an agent, it may finish your request before a task that arrived meanwhile. If the card shows `✉ delivered` and it ends its turn without the task, ask it to do the task or delegate again. If the badge still shows a count, look at the pane before delegating again.

### An inbox request is refused

The deck accepts an agent's inbox requests only from a process carrying that pane's deck environment, running as the deck's user. When it refuses one, the card says `Messages can't reach this agent`, the cause, and `Restart it from the deck; messages addressed to it are not handed to the restarted agent, so have them sent again.` (TUI: `i` on the card for the whole notice). The refused command prints a code:

| Code | What to do |
| --- | --- |
| `inbox_other_user` | Run it as the user that runs the deck. |
| `inbox_peer_unidentified` | Run it again from the agent's pane and let it finish; if always refused, use fewer launchers in between. |
| `inbox_component_not_caller`, `inbox_receiver_above_agent` | Run the inbox command from the agent's own integration, not a shell carrying its environment. |
| `inbox_nested_agent` | Run it from the pane's own agent, not one it started. |
| `inbox_not_agent_process` | Run it from the agent's own pane. |

`token_names_another_pane`, `missing_token` or `unknown_token` mark no card: run the command from the agent's current pane, or restart an agent that outlived its daemon.

## The doorbell

### An agent shows the doorbell instead of waking

```text
(bmrvzx) dot-agent-deck: message m-… waiting, run: /home/you/.local/bin/dot-agent-deck inbox fetch
```

This is the doorbell: a message waits and native wake is unavailable. It is expected for Claude Code when its own wake-up is not working, and for an idle Codex or Antigravity with an empty box ([Which agents wake for messages](orchestration-delivery.md#which-agents-wake-for-messages)). For native wake, run `dot-agent-deck hooks install` (for OpenCode, `--agent opencode`) on the agent's host after upgrading, and restart the agent. If the install cannot edit OpenCode's `tui.json`, add the path it prints to that file's `plugin` list.

**The doorbell waits** while the agent is busy or asks a question, while its box shows anything, and once you have typed into the box. Where the deck checks the box (Linux, Claude Code or Codex it recognises), it rings once the box is empty again; elsewhere (macOS, an unrecognised launcher, Antigravity) typing keeps it off until the agent restarts (for Antigravity, until you send it a prompt), so ask the agent to run `dot-agent-deck inbox fetch` or send it a prompt. [Why a message is waiting](orchestration-delivery.md#why-a-message-is-waiting) explains each `waiting: …` line on the card.

**A card that reads busy with nothing from the agent for 15 minutes** says `not taken: the agent shows as busy but has sent nothing for a while. Ask it to run dot-agent-deck inbox fetch.` The deck then rings anyway if the agent's box is empty and ready: that is how an agent you stopped mid-turn with Esc, which can leave its card busy, still gets its next message. On macOS or wherever the deck can't check the box, the Esc counts as typing, so ask the agent to run `dot-agent-deck inbox fetch` or send it a prompt.

### A card says `waiting for the agent to fetch it. Send it a prompt.`

The deck is not typing the doorbell into this agent. **Type a prompt in the agent's own pane**: a working integration hands over the messages at that turn; otherwise ask the agent to run `dot-agent-deck inbox fetch`. Sending another message or delegating again waits the same way. **Let the agent take its messages before restarting it**: a restart does not hand them to its replacement.

Run `dot-agent-deck daemon status`: a line under the table names the cause, for example `2: messages held (cannot_type/unknown_release): …`, and `--json` has it in `inbox.hold_detail.cause`. The daemon also writes each change of cause to [its log](troubleshooting.md#the-daemons-own-log) (for a deck in a cluster, [the pod's](remote-kubernetes-troubleshooting.md#read-the-decks-log)) in a `doorbell hold` line, so you can look it up later. The table's `pane release` lines are in that log too.

| Cause | What to do |
| --- | --- |
| `turned_off` | You turned the doorbell off ([below](#the-doorbell-misbehaves-after-an-agent-update)); set the key back to `true` and restart the agent. If you didn't, `config.toml` is broken (next paragraph). |
| `agent_not_supported` (OpenCode, Pi) | They take messages through their own integration. |
| `unknown_agent` | Send the agent a prompt. |
| `unknown_release`, `pane release` says `closed at first prompt` | The agent was resumed or started outside the deck. Start it afresh from the deck; if it persists, update the deck. (`unknown_release` at start, followed by a `pane release` line naming a version, is normal.) |
| `unknown_release`, `pane release` says `closed at byte limit` | The launcher printed a lot first (Devbox or Nix installing). Once installed, send the agent a prompt so it takes its messages, then restart it. |
| `agent_unproven` | Update the deck. |
| `scanner_geometry`, `scanner_budget` | The pane was very large. Make the window smaller and start the agent afresh. |
| `release_conflict`, `input_mode_conflict`, `attempt_exhausted` | Send the agent a prompt so it takes its messages, then restart it from the deck. |
| `sandbox_starting`, `sandbox_reconnecting`, `sandbox_waking`, `sandbox_wake_failed` | An agent on a deck in a cluster that the deck can't reach now. It gets its messages once the deck does; if that takes long, see [Troubleshoot a Deck in a Cluster](remote-kubernetes-troubleshooting.md#when-messages-wait-for-an-agent). |
| `box_not_checked` in a cluster | Something was typed into the agent's input box. Send the agent a prompt. |
| `box_not_checked` (Codex) | Something was typed into a Codex whose box the deck can't check (a shell pane, a launcher not naming Codex, macOS or Windows). Your answer to a question Codex asks as it starts, such as whether to trust the folder, counts. For a launcher, add `agent = "codex"` beside the role's `command` ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)) and restart the agent. |
| `key_binding` (Codex) | [A key binding uses a letter the deck types](#a-codex-card-says-a-key-binding-uses-a-letter-the-deck-types). |
| `paste_as_keys` (Codex on Windows) | [The deck can't type its notice](#a-codex-card-on-windows-says-the-deck-cant-type-its-notice). |
| `bindings_unreadable` (Codex) | The deck couldn't read Codex's key bindings: Codex was just starting, one of its `config.toml` files is broken or can't be opened, or its disk is slow to answer. Fix the file if one is broken; the deck tries again on its own. On Linux, a Codex started with no environment variables at all (`env -i codex`), or with more than 1 MiB of them, gets no notice until you restart it with a normal environment. On Windows, see [the deck can't type its notice](#a-codex-card-on-windows-says-the-deck-cant-type-its-notice). |
| `input_mode_unverified` | The deck has not yet confirmed how the pane reads its input. On a busy machine this clears by itself, usually within a minute; if it stays, the pane runs an older `dot-agent-deck`, so restart the agent. |

**A broken `config.toml` holds the doorbell off** for Claude Code, Codex and Antigravity, and a [debug log](troubleshooting.md#enabling-debug-logs) names it (`invalid config at` or `config at`). `dot-agent-deck config get doorbell.claude` prints `Invalid config at <path>: <error>` or `Failed to read config at <path>: …`. Fix the file by hand, then restart the agent.

### A Codex card says a key binding uses a letter the deck types

*Codex only, in the desktop app and the TUI.*

The agent's card in the TUI, and its pane in the desktop app, say `waiting: a Codex key binding uses a letter the deck types. Send it a prompt, or change the binding and restart Codex.` In Codex you bound one of the characters `b f g i m r v w x z ( )`, on its own, to an action in lists or in approval prompts. The deck's notice starts with some of those characters, so a list or a prompt that opened at that moment could take one as your key. The deck therefore types no notice into that Codex.

- **To hand over the waiting message now**, type a prompt in Codex's pane.
- **To get automatic delivery back**, give the action another key. Look under `[tui.keymap.list]` and `[tui.keymap.approval]` in `~/.codex/config.toml` (or `config.toml` in the folder `CODEX_HOME` names), in the project's `.codex/config.toml`, in any `-c` option you start Codex with, and in the machine-wide `/etc/codex` (on Windows `OpenAI\Codex\config.toml` in the ProgramData folder, usually `C:\ProgramData\OpenAI\Codex\config.toml`) if your machine has it. A combination such as `alt-b`, or a letter not listed above, is fine. Then restart Codex from the deck once it has taken its messages.

The [deck log](troubleshooting.md#enabling-debug-logs) names the action, such as `list.accept`, and where it was set (`user`, `project`, `system` or `command line`) in its `clause="key_binding"` line. You see the same line when one of those two sections holds a key the deck can't read. What you send by pressing a button in a [Brief](brief.md) still reaches Codex. Other agents are not affected: the deck reads these settings for Codex alone.

### A Codex card on Windows says the deck can't type its notice

*Codex on native Windows, in the desktop app and the TUI.*

The deck types a notice into Codex only when none of it can act as a key in one of Codex's dialogs. When it can't be sure, the messages wait and Codex's card says why. **To hand them over now, type a prompt in Codex's pane.** To get automatic delivery back:

- `waiting: this console hands the deck's notice to Codex as separate keys. Send it a prompt, or restart Codex. If that does not help, update Codex and Windows.` Codex checks once, as it starts, whether it can take a paste as a whole, and on a busy machine it can miss the answer. Once it has taken its messages, restart Codex from the deck, with fewer agents starting at once. If the card says it again, update Codex to 0.175.0 or later, then Windows. What you send by pressing a button in a [Brief](brief.md) waits for the same reason.
- `waiting: the deck can't read this Codex's key bindings. Send it a prompt.` The deck reads the key bindings of the Codex running in the pane. Start it as `codex` or `codex.exe`, not under another program name or as an administrator from an ordinary deck, and check that its `config.toml` files are valid and can be opened. The words go by themselves when Codex was only just starting.

### The doorbell misbehaves after an agent update

*Applies to Claude Code, Codex and Antigravity.*

An agent release that changes its screen or keys can make the doorbell land in the wrong place, stay in the box, miss Enter, send keys to a dialog, flicker the box, or open your editor. Turn it off for that agent on the daemon's host:

```bash
dot-agent-deck config set doorbell.claude false
dot-agent-deck config set doorbell.codex false
dot-agent-deck config set doorbell.antigravity false
```

Then restart the agent once it has taken its messages. Its messages arrive through its own wake-up and hooks, or at your next prompt. `DOT_AGENT_DECK_DOORBELL_CLAUDE=0` (and `_CODEX`, `_ANTIGRAVITY`) in the daemon's environment wins over the file, including a value `daemon install` saved; if the doorbell keeps running, check that you restarted the agent and that none of them is set to `1`, `true` or `on`. When a deck release fixes your agent's version, set the key back to `true` ([Turn the doorbell off for an agent](orchestration-delivery.md#turn-the-doorbell-off-for-an-agent)).
