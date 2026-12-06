# Troubleshooting agent input and messages

This page covers what reaches an agent's input box in DOT Deck (`dot-agent-deck`): the keys you type into its prompt, and the deck messages (delegated tasks, notices, replies) the deck hands it. When a message waits, `dot-agent-deck daemon status` shows the agent's INBOX and WAKE, and asking the agent to run `dot-agent-deck inbox fetch` in its pane hands it what is waiting. Each entry applies to the desktop app and the TUI unless it names one client.

Hooks and status are in [Troubleshooting agents, hooks and status](troubleshooting-agents.md); `delegate`, `work-done` and `dispatch` errors are in [Troubleshooting orchestrations and schedules](troubleshooting-orchestration.md).

## Typing into an agent's prompt

### Shift+Enter or Ctrl+Enter Sends the Message

In an agent's pane, in the [desktop app](desktop/index.md) or in the TUI, **Shift+Enter** and **Ctrl+J** insert a new line in the agent's draft and **Enter** sends it, the same as when you run the agent directly. Both newline keys work in Claude Code, OpenCode, Codex, Pi and Devin; in Antigravity they have not been checked.

**Ctrl+Enter** reaches the agent as Ctrl+Enter, and agents do different things with it (an agent's update can change this):

| Agent | Ctrl+Enter |
| --- | --- |
| Claude Code | Sends the message (its own "send now" shortcut) |
| OpenCode | Inserts a new line |
| Codex, Pi, Devin | Nothing |
| Antigravity | Not checked |

If you want a new line, use Shift+Enter or Ctrl+J. The desktop app needs no configuration for any of this. The TUI asks the terminal for the enhanced ("kitty") keyboard protocol at startup, which is what lets it tell the keys apart; a terminal that supports that protocol needs no configuration. If you already have `keybind = shift+enter=csi:13;2u` in your Ghostty config, it does no harm.

If Shift+Enter still sends the message in the TUI:

- **You are running the deck inside tmux.** The deck does not enable the enhanced protocol when the terminal does not report support for it, which is the usual case inside tmux, and Shift+Enter then arrives as plain Enter. Run the deck outside tmux, or have tmux pass extended keys through with `set -s extended-keys always` and `set -s extended-keys-format csi-u` in `~/.tmux.conf`.
- **Your terminal does not support the enhanced protocol.** If it supports custom key bindings, bind Shift+Enter to the CSI u sequence yourself (in Ghostty, the `keybind` line above). The deck forwards the modifier either way.
- **Your deck is older than this behaviour.** Upgrade.

### An editing shortcut does nothing in an agent's prompt

In an agent's prompt, in the desktop app or in the TUI, the same editing shortcuts work on every platform: `Home`, `End`, `⌘←`, `⌘→`, `Ctrl+←`, `Ctrl+→`, `⌥←`, `⌥→`, `⌘⌫`, `Ctrl+Backspace`, `⌥⌫`, `Ctrl+Delete` and `⌥⌦` (`⌥` is `Alt` and `⌘` the Windows or Super key outside a Mac), plus the paste key. [Editing an agent's prompt](keyboard-shortcuts.md#editing-an-agents-prompt) has the table. If one of them does nothing, or deletes or moves by a single character instead of a word or a line:

- **Your deck or desktop app is older than this behaviour.** Earlier releases deleted or moved one character for some of these chords, sent nothing for `⌘←` and `⌘→`, typed `Ctrl+V` into the agent on Windows instead of pasting, or typed `[3~`, `[D` or `[C` into the prompt. Upgrade.
- **Your system keeps the key.** macOS switches Spaces on `Ctrl+←` / `Ctrl+→`, and Windows and most Linux desktops arrange windows on the Windows key or Super with an arrow, so neither client receives those chords. Use `Home`, `End` or the `⌥` chords instead.
- **In the desktop app on Linux: a Super chord.** The app cannot see the Super key, so `Super+←` arrives as a plain `←`. Use `Home` and `End`.
- **In the TUI: your terminal keeps the key or sends a plainer one.** iTerm2 switches tabs on `⌘←` / `⌘→`, and a terminal without the enhanced keyboard protocol (GNOME Terminal, Konsole, or any terminal inside tmux) sends `Ctrl+Backspace` as a one-character backspace. [Editing an agent's prompt](keyboard-shortcuts.md#in-the-tui-what-your-terminal-passes-on) says what to set in each.

**Check it worked:** type a few words into the agent's prompt, without sending them, and press `Ctrl+Backspace` or `⌥⌫`. The last word disappears.

### A card says `input held: …`

*Applies to the desktop app and the TUI on Linux, for Claude Code and Codex started in their pane directly or through a launcher the deck knows runs them ([how it checks Claude Code](orchestration-delivery.md#how-the-deck-checks-claude-codes-input-box), [how it checks Codex](orchestration-delivery.md#how-the-deck-checks-codexs-input-box)). The deck checks no input box on macOS, so these lines don't appear there.*

Before the deck types into such an agent's input box, it checks that the box is empty. While a check runs, the deck keeps what you type into that agent's pane, and an answer it is sending to the agent's question for you, and passes it on when the check ends, so your keys and the deck's don't mix. A check that ends within a moment shows nothing; a longer one shows one of these lines on the desktop tile and the TUI card:

| The card says | What to do |
| --- | --- |
| `input held: the deck is checking the input box; what you typed or answered will appear in a moment` | Nothing: it goes away when the check ends. |
| `input held: the agent hasn't opened the deck's check yet; …` | Wait. The agent may be busy. If it stays, see [A Claude Code agent can hold your typing until it restarts](#a-claude-code-agent-can-hold-your-typing-until-it-restarts). |
| `input held: the agent hasn't come back from the deck's check; …` | Wait. If it stays, look at the agent's pane, and see the [Claude Code](#a-claude-code-agent-can-hold-your-typing-until-it-restarts) and [Codex](#a-codex-agent-can-hold-your-typing-until-it-is-replaced) entries. |
| `input held: the agent didn't open the editor for your Ctrl+G; …` | You pressed `Ctrl+G` and the agent didn't open its editor for it. Look at the agent's pane. |
| `input held: too much typing is waiting; the rest is paused` | Stop typing until the line goes away. What you type meanwhile waits too. |

**To get a stuck pane back, close it and start the agent again:** in the desktop app, press the stop control on the agent's row and then **Close agent**; in the TUI, press `Ctrl+D` to leave the pane, then `Ctrl+W`, and choose **Close**. What was held is discarded, so type it again.

**After the agent opened your editor during a check, a later `Ctrl+G` isn't delivered** until the agent restarts. Usually the deck refuses it, and the desktop tile and the TUI's status line say `Input not delivered: your Ctrl+G and what you typed after it; the deck passes no more Ctrl+G to this agent until it restarts`. That `Ctrl+G`, and anything typed straight after it, is lost; what you type from then on reaches the agent. This includes a `Ctrl+G` inside a terminal editor the agent has open in its pane: emacs's `C-g` and nano's help key stop working there until the agent restarts, so leave such an editor another way (emacs: `C-x C-c`; nano: `Ctrl+X`). Until the agent restarts, the deck doesn't type its messages into that agent's input box either. Sometimes the deck keeps your typing instead of refusing: the card shows `input held: …`, and what it kept is discarded when the agent restarts.

**If your editor opens in its own window** (a GUI editor in `$VISUAL` or `$EDITOR`), what you type in the agent's pane while that window is open is kept: Claude Code gets it once you close the editor, and Codex discards it, so in a Codex pane type it again after the editor closes.

**If the agent's pane is closed or the agent is replaced while something is held, the held typing never reaches it.** When the deck replaces the agent in the same pane, for example an orchestration worker with `clear = true` taking its next task, the new agent's card and tile say `not delivered: your held typing; restarting the agent discarded it. Type it again if you still need it.` It goes away when you type into that pane, and it can be about typing you did for an agent two or more replacements back.

#### A Codex agent can hold your typing until it is replaced

Rarely, a Codex agent comes back from the deck's check in a way the deck doesn't recognise. Its card keeps saying `input held: the agent hasn't come back from the deck's check; …`, and what you type in its pane, `Ctrl+C` included, keeps waiting until the agent in that pane is replaced. Close the pane and start the agent again (in the desktop app: the stop control, then **Close agent**; in the TUI: `Ctrl+D`, then `Ctrl+W`, **Close**), then type again what you had typed.

#### A Claude Code agent can hold your typing until it restarts

Rarely, for example on a very busy machine, a Claude Code agent's card keeps saying `input held: the agent hasn't opened the deck's check yet; …` or `input held: the agent hasn't come back from the deck's check; …`. The check has no time limit, so this can last until the agent restarts.

- **"hasn't opened the check yet":** what you type in its pane, `Ctrl+C` included, keeps waiting.
- **"hasn't come back":** letters you type still appear, up to a few KB, but `Enter`, `Backspace`, `Ctrl+C` and the other [keys that wait for a check to end](orchestration-delivery.md#how-the-deck-checks-claude-codes-input-box) do nothing, and neither does anything after them.
- **An editor the check opened** in its own window, or a line editor such as `ed` that runs in the pane: a few KB typed without `Enter` waits until the editor closes. `ed` then never gets the `Enter` it needs, so close the pane. A full-screen editor such as vim or nano is not affected.
- **A great deal of typing waiting:** the card says `input held: too much typing is waiting; the rest is paused`, and what you type waits too.

Close the pane and start the agent again (in the desktop app: the stop control, then **Close agent**; in the TUI: `Ctrl+D`, then `Ctrl+W`, **Close**). What was held is discarded, so type it again.

### Claude Code's input box is never checked

If a Claude Code agent on Linux, started in its pane directly or through a launcher the deck checks, shows `waiting: ask the agent to run dot-agent-deck inbox fetch; …` once you have typed into it, the deck may have found nowhere safe to keep the helper it checks the box with. It keeps the helper in `editor` under its state directory (`~/.local/state/dot-agent-deck` unless you set `XDG_STATE_HOME` or `DOT_AGENT_DECK_STATE_DIR`) or, failing that, under `$XDG_RUNTIME_DIR/dot-agent-deck`. A place is used only when every directory on its path belongs to you or to root and can't be written by its group or by others (a shared directory with the sticky bit set is fine). With a `umask 0002`, the default on Debian and Ubuntu, `~/.local` is often group-writable, so the deck falls back to `$XDG_RUNTIME_DIR`, which some sessions don't set (`su`, some SSH or container sessions). The deck log says `editor helper root passed over: its path isn't trusted` for each place it skipped.

Remove the group's write access, for example `chmod go-w ~/.local ~/.local/state`, then start the agents again. A daemon that couldn't set the helper up tries again at the first agent it starts a minute or more later, so you don't need to restart it.

The same `waiting: …` line, for a Claude Code or a Codex agent, can also mean the deck couldn't write the helper at all, for example because `$XDG_RUNTIME_DIR` is full (`df -h "$XDG_RUNTIME_DIR"`). The deck log then says `editor helper instance not made`, with the error (`Io(Some(28))` is no space left). Free some space there; the daemon tries again a minute later.

### Claude Code's empty input box reads as a draft

If a Claude Code agent's desktop tile and TUI card keep saying `waiting: there may be an unsent draft. Send it or clear it.` while its input box is empty, the deck may be refusing to read what Claude Code writes when the deck checks the box. It reads that only from `claude-<your user id>` under `TMPDIR` (or `/tmp` when `TMPDIR` is unset), and only when every directory on that path belongs to you or to root and is not writable by its group or others (apart from a shared directory with the sticky bit set, such as `/tmp`), on a local ext4, XFS, Btrfs or tmpfs filesystem, not a network or overlay one.

Check the directories on the path to `$TMPDIR` with `ls -ld`. If one of yours is group- or other-writable, which a `umask 0002` does, remove that write access, for example `chmod go-w "$TMPDIR"` (mode `0755` or stricter); the next check reads the box. Or start the agent with `TMPDIR` unset, or set to a directory only you can write, and restart it from the deck. Meanwhile, a prompt you send the agent takes its messages.

### A Codex agent's card names its `editor` directory

When the deck checks a Codex agent's input box, it reads what Codex writes into `editor` in Codex's home directory (`~/.codex` unless you set `CODEX_HOME`), and only when every directory on its path belongs to you or to root and is not writable by its group or others (a sticky shared directory is fine), on a local ext4, XFS, Btrfs or tmpfs filesystem. If `editor` doesn't exist when the deck starts a Codex agent, the deck creates it, readable and writable only by you. It never creates Codex's home directory, and never changes an existing `editor` directory.

With a `umask 0002`, a Codex that created `editor` itself left it group-writable, and the deck doesn't check that agent's box. Once you have typed into the box and messages wait, the card and tile say `waiting: the deck can't check this agent's input box: others can write to “/home/you/.codex/editor”, a directory you own. Remove the write permission others have on that directory, with chmod g-w (and chmod o-w if others can write too) on it.`, and the [deck log](troubleshooting.md#enabling-debug-logs) has a `codex editor directory held` line with the exact command, for example `chmod g-w '/home/you/.codex/editor'`. Run it, then restart the agent from the deck. Until then, a prompt you send the agent hands it its waiting messages.

If `~/.codex` itself, or a directory above it, is writable by your group or others, the deck creates nothing in it; the log's `codex editor directory not created` line names that directory. Remove that write access (`chmod go-w ~/.codex`), or point `CODEX_HOME` at a directory only you can write, then restart the agent from the deck.

## Deck messages

### A message says not delivered

The desktop tile shows **error** and the TUI card **Error**, with a `not delivered: …` line naming the problem; the desktop app counts these agents under **ERROR**. When the agent's pane has ended, the desktop app no longer shows its tile: read the line in the evidence rail. An orchestration role whose command exited shows a row that says so ([A role card says "Exited"](orchestration.md#a-role-card-says-exited)).

Open the pane first: the agent may have exited, or its integration may have repeatedly taken messages without acknowledging them. `dot-agent-deck daemon status` shows **INBOX** and **WAKE**; inside the recipient's pane, `dot-agent-deck inbox list` shows recent delivery states and `inbox fetch` reads and acknowledges waiting messages. `not delivered` means the deck stopped trying, not that the agent never got the message, so check the pane before posting it again; if the agent takes it after all, the error can clear and an orchestrator can be told the task arrived.

Refresh the integration with `dot-agent-deck hooks install` on the machine running the agent, then restart the agent, and check that its command starts. If a delegated task belonged to an exited agent, ask the orchestrator to delegate it again to the replacement.

When the pane ended before the agent took a message, the line says what ended it (an orchestrator with a task the agent hadn't taken is told the same):

- `the command started in the agent's pane exited (code N)`: the command the deck started, such as `claude` or `devbox run codex-big`, exited with code N. An agent that command started in the background can still be running: check before you start another.
- `the deck's connection to the agent's pane ended`: the pane's terminal closed while the command was still running. The agent may still be running, but the deck can no longer reach it: stop it yourself if it is, then restart the agent from the deck.
- `the agent's pane was replaced` or `the pane was closed`: the pane was given to a new agent, or closed. The message stays with the agent that was there.
- `the agent's pane ended`: a new agent was being started in the pane but had not started yet, or failed to start.

Restarting a worker with `dot-agent-deck pane restart` cancels its waiting tasks instead, and the orchestrator that asked for the restart isn't told about them.

### A message says delivery uncertain

The deck handed a message to the agent, then lost track of whether the agent got it, and neither marked repeats nor a few minutes of trying settled it (for example because the agent's deck integration stopped). It applies to Claude Code, OpenCode and Pi agents. Open the pane and look: if the agent is working on it, Cancel the delivery; if it never saw it, Retry. In the desktop app use the tile's **Retry** or **Cancel**; in the TUI press `i` on the card and then `r` or `c`. A message out of attempts offers only Cancel: post it again if it is still needed. If `r` answers `make the window taller to see what Retry does` or `make the window wider to see what Retry does`, make the TUI's window larger and press `r` again.

### A card says a message may not have reached the agent

`✉ may not have reached the agent` appears only for Pi: the deck handed Pi a message, and Pi has been idle for a few minutes without starting on it. Pi usually took the message and could not start a turn: look in its pane for an error, such as a model provider it has no credentials for, and fix that first. Then, in the desktop app use the tile's buttons, or in the TUI press `i` on the card:

- **Retry** (`r`) if the message is not in Pi's pane, or Pi stopped before working on it. The deck sends it again, marked as a possible repeat.
- **Cancel** (`c`) if you no longer want it delivered. It cannot take back a copy Pi already has.

The notice goes away as soon as Pi starts working, and can come back a few minutes after that turn ends if the message is still not picked up. The deck does not send the message again until you choose Retry ([Delivery in the desktop app and the TUI](orchestration-delivery.md#delivery-in-the-desktop-app-and-the-tui)).

### A card says messages may repeat or deck messages are paused

`messages may repeat: the deck cannot record message receipts for this agent (…)` means the deck could not write its receipts, usually because its state directory is full or not writable; the reason follows. Messages are still delivered, but one may be sent twice. Free the space or fix the permissions, then restart the agent. When the reason says `the receipt spool could not start`, fix the state directory, then restart the deck itself, since restarting the agent does not start the spool.

`deck messages paused: N delivered messages still wait for proof that older copies cannot run; restart the agent to clear them` means the deck stopped handing this agent new messages until it can account for ones it already delivered. A long-running OpenCode session can build this up after cancelled messages. Restarting the agent clears it, but the messages waiting for it are not handed to the restarted agent: they show as not delivered, and an orchestrator is told about each of its tasks so it can delegate them again. Post or delegate any other waiting work again.

### Claude Code shows an error from the deck's hook

The deck's hooks in Claude Code take deck messages and confirm them to the deck. When one cannot, Claude Code shows an error starting with `dot-agent-deck:`, the hook takes no new message, and waiting messages stay with the deck:

| The error says | What to do |
| --- | --- |
| `the deck daemon did not answer in time whether it serves message receipts, so this hook took no message and left the messages waiting for this agent queued` | The deck is busy, or runs an older `dot-agent-deck` than the hooks. Once is harmless. If it keeps happening, make the deck and the hooks the same release: restart the daemon on the hooks' release, or run `dot-agent-deck hooks install --agent claude-code` with the release the daemon runs, then restart the agent. |
| `the deck daemon did not answer in time …, so this hook did not confirm to it that the message in this prompt was received, and took no further message` | The same, for a message already in the prompt; the deck may send it again, marked as a possible repeat. Same fix. |
| `the deck daemon did not confirm that it serves message receipts, so no message was taken` | The daemon is most likely older than the hooks. Restart it on the newer release, or run `dot-agent-deck hooks install --agent claude-code` with the release the daemon runs, then restart the agent. |
| `the deck daemon did not confirm that it serves message receipts, so this hook did not confirm to it that the message in this prompt was received` | The same, for a message already in the prompt. Same fix. |
| `the connection to the deck daemon was lost before it answered whether it serves message receipts` | The daemon may have stopped or restarted. If the error goes on to name the message in this prompt, Claude Code has it but the deck was not told. Check the daemon with `dot-agent-deck daemon status`; if this keeps happening while it runs, restart the agent. |
| `the deck socket refused this hook access` | Another user's deck listens on the socket, or permissions keep you out. Point `DOT_AGENT_DECK_SOCKET` / `DOT_AGENT_DECK_ATTACH_SOCKET` at your own deck's sockets or unset them, or fix the permissions of the socket and the directories above it. Then restart the agent. |

`hooks install` rewrites all of Claude Code's deck hooks together; restarting the agent alone does not change them. While the hooks are older than the daemon, `dot-agent-deck inbox fetch` from the daemon's release, run in the agent's pane, can still read its waiting messages. When the daemon is the older one, see [Codex's deck hook or `inbox fetch` shows an error](#codexs-deck-hook-or-inbox-fetch-shows-an-error).

### Codex's deck hook or `inbox fetch` shows an error

Codex's deck hooks and `dot-agent-deck inbox fetch` take deck messages and confirm each one. When the daemon cannot take that confirmation, they take no message and say why; the messages stay with the deck. If Codex shows nothing and the agent's messages wait, ask the agent to run `dot-agent-deck inbox fetch` and show you what it prints:

- `Could not fetch messages: the deck daemon did not confirm that it can hand them to this dot-agent-deck inbox fetch, so no message was taken and they stay waiting` — the daemon most likely runs an older `dot-agent-deck` than the one on the agent's `PATH`. Restart the daemon on the newer release ([Recycling the daemon](troubleshooting.md#recycling-the-daemon)), or run `inbox fetch` with the `dot-agent-deck` the daemon runs.
- `Could not fetch messages: the deck daemon did not answer in time whether it can hand them to this dot-agent-deck inbox fetch` — the daemon is busy, or older. Run the command again; if it keeps happening, restart the daemon on the newer release.
- `Could not fetch messages: the deck daemon did not answer this fetch in time` or `the connection to the deck daemon was lost after this fetch was sent` — the deck offers any messages it set aside again later, marked as a possible repeat; nothing else is needed.
- `Could not print every message` or `none of them was printed` — the output was closed or cut short, or the deck took the messages back first (for example after **Cancel**). The deck offers again any message still waiting.
- `The deck refused to fetch messages: this dot-agent-deck is older than the deck daemon and can no longer take messages, so none was taken and they stay waiting` — upgrade the `dot-agent-deck` on the agent's `PATH`, or run `inbox fetch` with the one the daemon runs. Codex's hooks from such a release take nothing either ([A card says the deck integration is out of date, too old, or not connected](troubleshooting-agents.md#a-card-says-the-deck-integration-is-out-of-date-too-old-or-not-connected)).
- From Codex's hook, `the deck daemon did not confirm that it serves message receipts` or `did not answer in time` — restart the daemon on the hooks' release, or run `dot-agent-deck hooks install --agent codex` with the release the daemon runs, then restart the agent.

The connection and socket errors read as they do for Claude Code ([Claude Code shows an error from the deck's hook](#claude-code-shows-an-error-from-the-decks-hook)) and have the same fixes.

### An agent finishes an interrupted request before a delegated task

If you interrupt an agent and a delegated task arrives soon after, the agent may finish the request you interrupted first. When its card or tile shows `✉ delivered`, or you can see the task in its pane, the order is the agent's choice; if it ends its turn without doing the task, ask it to, or delegate it again. If the badge still shows a count (`✉N queued`, `✉N waiting to wake: send it a prompt`, or `✉N` with a reason under the directory), the agent has not acknowledged the task yet, but the count includes messages it took without acknowledging, so look at its pane before delegating again ([Delivery in the desktop app and the TUI](orchestration-delivery.md#delivery-in-the-desktop-app-and-the-tui)).

### An inbox request is refused

An agent's hooks, plugin, extension and tool shell take its deck messages by running `dot-agent-deck` with the deck environment of the agent's pane. On Linux and macOS the deck accepts such a request from a process that carries that pane's current deck environment and runs as the deck's user, including one the agent started outside its pane, such as Claude Code's background session.

When the deck refuses one of the agent's own requests while messages wait, the desktop tile and the TUI card say `Messages can't reach this agent`, the cause, and `Restart it from the deck; messages addressed to it are not handed to the restarted agent, so have them sent again.` In the TUI, press `i` on the card to read the whole notice. The refused command prints the cause with a code:

| Code | Cause | What to do |
| --- | --- | --- |
| `inbox_other_user` | the request came from a process outside the agent, running as another user | run it as the user that runs the deck |
| `inbox_peer_unidentified` | the deck could not identify the requesting process (it exited first), or where the receiving process sits relative to the agent (a process between them exited, or a very long chain of launchers) | run the command again from the agent's pane and let it finish; if it is refused every time, start the agent with fewer launchers in between |
| `inbox_component_not_caller` | the agent's integration named another process as the receiver | run the inbox command from the agent's own integration |
| `inbox_receiver_above_agent` | the request named a process the agent runs under (its terminal, the deck) as the receiver, as when a shell outside the agent carries its deck environment | run the inbox command from the agent's own integration |
| `inbox_nested_agent` | an agent of the same kind running inside the agent asked for its messages | run it from the pane's own agent, not one it started |
| `inbox_not_agent_process` | the request came from outside the agent, on a system where the deck cannot check the user | run it from the agent's own pane |

If the notice stays after the cause is fixed, restart the agent from the deck. Messages already addressed to it are not handed to the restarted agent: an orchestrator is told about each of its tasks among them, and others have to be sent again.

Some refusals mark no card, because the deck cannot tell which agent the request is from: another pane's deck environment (`token_names_another_pane`), none at all (`missing_token`), or that of an agent the deck has since restarted or a daemon since replaced (`unknown_token`). Run the command from the agent's current pane, or restart an agent that outlived the daemon that started it.

## The doorbell

### An agent shows the doorbell instead of waking

A line such as `(bmrtzx) dot-agent-deck: message m-… waiting, run: /home/you/.local/bin/dot-agent-deck inbox fetch` is the doorbell: a message is waiting and native wake is unavailable. It names the `dot-agent-deck` the daemon runs from. It is expected for Claude Code when its own wake-up isn't working, and for an idle Codex or Antigravity whose input box is empty. The deck types it into no other agent, nor into one whose doorbell you turned off; such an agent's card says `waiting for the agent to fetch it. Send it a prompt.` instead. [Which agents wake for messages](orchestration-delivery.md#which-agents-wake-for-messages) lists the delivery paths and the OpenCode configuration remedy.

Run `dot-agent-deck hooks install` after upgrading (for OpenCode, `--agent opencode`), on the host where the agent runs, then restart the agent. If installation says it cannot edit OpenCode's `tui.json`, add the exact path it prints to that file's `plugin` list, keep the other entries, and restart OpenCode.

**The doorbell waits** while the agent is busy or needs a permission or dialog answer, while its input box shows anything or a menu covers it, after Claude Code starts until its box is on screen, for about seven seconds after Codex's empty box appears, and after Antigravity starts until it reports its box is up. It also waits once anything has been typed into the box since the deck last knew it was empty:

- **Where the deck checks the box** (Linux, Claude Code or Codex started in the pane by a command the deck recognises as that agent, or one whose role declares the agent, as [How the deck checks Claude Code's input box](orchestration-delivery.md#how-the-deck-checks-claude-codes-input-box) and [Codex's](orchestration-delivery.md#how-the-deck-checks-codexs-input-box) list; Claude Code also needs [somewhere safe for its helper](#claude-codes-input-box-is-never-checked)), it rings once the box is empty again, so clear it any way you like.
- **Where it can't** (Claude Code or Codex through a launcher the deck does not recognise, such as `npx` or `devbox run`, whose role doesn't declare it, or typed into a shell pane; either on macOS; and Antigravity), once you have typed into the pane its doorbell stays off until the agent restarts, or for Antigravity until you send it a prompt. Ask the agent to run `dot-agent-deck inbox fetch`, or send it a prompt. For `agy`, a prompt sent with Enter with nothing typed after it, or a dialog (such as the folder-trust question) answered with a single key, number, Enter or Esc, leaves the doorbell on.

**When messages have waited a couple of minutes** while the agent is not working, the card and the tile say why when the deck can tell, for example `waiting: ask the agent to run dot-agent-deck inbox fetch; …`, `the deck can't check this agent's input box`, `a paste into its input has not finished`, or `the agent may be waiting at a prompt` ([what each asks of you](orchestration-delivery.md#delivery-in-the-desktop-app-and-the-tui)); otherwise `waiting to wake: send it a prompt`. Send the agent any prompt and it takes its messages at that turn. On a busy machine `the deck can't check this agent's input box` can appear for a while even if you didn't use `Ctrl+G`, the Up arrow or an editor: send a prompt, or wait for the next check.

**When the card shows the agent busy for a long time**, the doorbell doesn't ring, and after 15 minutes of waiting with nothing from the agent the card and tile say `not taken: the agent shows as busy but has sent nothing for a while. Ask it to run dot-agent-deck inbox fetch.` Look at its pane and, if it is idle, ask it to run `dot-agent-deck inbox fetch`.

**If the deck does not recognise Claude Code's input box**, for example after a Claude Code update changes how it looks, it types nothing and the message waits. Type the agent's prompt yourself, or press Enter in its empty input box. When Claude Code's own wake-up is set up but a message still waits five minutes while it is idle, the deck rings the doorbell anyway. For other misbehaviour after an update, see [The doorbell misbehaves after an agent update](#the-doorbell-misbehaves-after-an-agent-update).

### A card says `waiting for the agent to fetch it. Send it a prompt.`

The deck is holding the agent's messages instead of typing the doorbell line, because it can't be sure the line would reach the agent's input box and nothing else. The desktop tile and the TUI card show the same words.

**First, type a prompt in that agent's own pane.** When the agent's deck integration works (Claude Code's or Codex's hooks, OpenCode's plugin, Pi's extension), it takes its waiting messages at that turn. When it doesn't (OpenCode or Pi before their integration connects, Codex with untrusted hooks), ask the agent to run `dot-agent-deck inbox fetch`, or repair its integration ([Which agents wake for messages](orchestration-delivery.md#which-agents-wake-for-messages)). Sending another message or delegating again is not a prompt: it waits the same way. A fetch takes the messages waiting now; it doesn't change whether later ones wait.

**Before you restart the agent, let it take its messages.** A restart doesn't hand waiting messages to the agent that replaces it: they show as not delivered, its orchestrator is told about each of its delegated tasks, a job offered to it goes back to its pool, and other messages have to be sent again.

**Find the cause in the [deck log](troubleshooting.md#enabling-debug-logs):** the agent's latest `doorbell off` line names it, and for a start-up screen the deck didn't read, the pane's `pane release` line says why. A `doorbell off` line naming `unknown_release` at a Claude Code or Codex start is normal when the `pane release` line after it names a version (such as `release=0.164.0`). A cause that can clear by itself (`input_mode_unverified`, `input_mode_stale` or `input_mode_cooked`) writes no `doorbell off` line; the agent's `doorbell hold` line names it after `cannot_type`.

| Cause | What to do |
| --- | --- |
| `turned_off` | You turned the doorbell off for this agent ([The doorbell misbehaves after an agent update](#the-doorbell-misbehaves-after-an-agent-update) has the keys and variables). A prompt hands it the messages. To turn it back on, set the key to `true` (or remove the variable) and restart the agent from the deck once it has taken its messages. On Claude Code 2.1.296 or later its own wake-up delivers without the doorbell: run `dot-agent-deck hooks install`, restart Claude Code from the deck, and `daemon status` shows `native` under WAKE. If you didn't turn it off, see the `config.toml` paragraph after this table. |
| `agent_not_supported` (OpenCode, Pi, Devin) | The deck doesn't type into these agents. OpenCode and Pi take messages through their own integration once connected; ask Devin to run `dot-agent-deck inbox fetch`. |
| `unknown_agent` | The deck doesn't know yet which agent runs in the pane (for example one started through a launcher whose hooks haven't reported). Send the agent a prompt. |
| `unknown_release`, `pane release` says `closed at first prompt` | The deck didn't see the agent's version on its start-up screen before the first prompt: the agent was resumed rather than started, started some way other than by the deck, or a newer version changed its start-up screen. Start it afresh from the deck with a command that starts a new session; if that still shows this, update the deck. |
| `unknown_release`, `pane release` says `closed at byte limit` | The launcher printed a lot before the agent started, such as a Devbox or Nix environment installing packages. Restart the agent from the deck once the environment is installed, or make the launcher quieter. |
| `scanner_geometry` | The pane was very large when the agent started. Make the window smaller, then start the agent afresh from the deck. |
| `scanner_budget` | The pane printed a very large amount of screen-clearing output at a very large size. Make the window smaller and start the agent afresh. |
| `release_conflict` | Two different versions appeared on the start-up screen. Start the agent afresh from the deck. |
| `input_mode_conflict` | The agent was restarted inside the same pane by something other than the deck. Restart it from the deck. |
| No `doorbell off` line for a Codex, and its `doorbell hold` line names `CannotType` after `unchecked` | Something was typed into the Codex's box and the deck can't check that Codex's box: Codex typed into a shell pane, started through a shell or launcher whose command doesn't name Codex (such as `sh my-codex.sh` or a `devbox run` script) with no `agent = "codex"` on its role, or running on macOS ([How the deck checks Codex's input box](orchestration-delivery.md#how-the-deck-checks-codexs-input-box)). For a launcher such as `devbox run codex-big`, add `agent = "codex"` beside the role's `command` ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)) and restart the agent once it has taken its messages. |
| `input_mode_unverified` | The deck can't confirm how the agent's terminal input is set up, for example because its pane runs an older `dot-agent-deck`. If you upgraded the deck since the agent started, restart the agent from the deck. |

**A broken `config.toml` holds the doorbell off.** When you didn't turn it off but see `turned_off`, the deck's `config.toml` on the daemon's host is there but unusable: it doesn't parse, a value has the wrong type, it is too large or unreadable, or it (or a folder it is in) is a link to something no longer there. The deck then holds the doorbell off for Claude Code, Codex and Antigravity, and the deck log has a line containing `invalid config at` or `config at` naming the file. To confirm, run `dot-agent-deck config get doorbell.claude`:

- a file that doesn't parse or has a wrong-typed value prints `Invalid config at <path>: <error>`;
- a broken link prints `Failed to read config at <path>: …` and then the default `true`, while the doorbell stays off;
- a file that is too large shows the file's own value, so read the deck log.

Fix the file by hand (for a link, restore its target), then restart the agent once it has taken its messages. A `DOT_AGENT_DECK_DOORBELL_CLAUDE`, `DOT_AGENT_DECK_DOORBELL_CODEX` or `DOT_AGENT_DECK_DOORBELL_ANTIGRAVITY` variable still wins over a broken file.

An orchestrator told about the hold keeps the reason it was given; it isn't told again when the reason changes.

### The doorbell misbehaves after an agent update

*Applies to the desktop app and the TUI, for Claude Code, Codex and Antigravity.*

The deck types the doorbell into every release of Claude Code, Codex and Antigravity the same way, pre-releases (such as `0.172.0-alpha.2` or `2.1.330-beta.1`) included, so a release that changed its screen or its keys can make the doorbell misbehave before a deck release catches up: the line lands in the wrong place or stays in the input box, Enter isn't taken, a dialog receives keys, the input box flickers, or your editor opens when you didn't press `Ctrl+G`.

Turn the doorbell off for that agent, on the daemon's host. This works with the desktop app and the TUI, and with a daemon that is already running:

```bash
dot-agent-deck config set doorbell.claude false
dot-agent-deck config set doorbell.codex false
dot-agent-deck config set doorbell.antigravity false
```

`DOT_AGENT_DECK_DOORBELL_CLAUDE=0`, `DOT_AGENT_DECK_DOORBELL_CODEX=0` or `DOT_AGENT_DECK_DOORBELL_ANTIGRAVITY=0` works too, but only when it is in the daemon's environment as the daemon starts ([Recycling the daemon](troubleshooting.md#recycling-the-daemon)). On Linux and macOS, `daemon install` saves these three variables from the installing shell for the service's next start (on macOS, the next login); reinstall with them unset to remove saved overrides before relying on the config keys ([Run the Daemon as a Service](daemon-service.md#what-the-service-changes)).

Then, once the agent has taken its waiting messages, restart it from the deck: the setting applies to agents started after the change. The deck then types nothing into that agent and doesn't check its input box; its messages arrive through its own wake-up and hooks, or at your next prompt, and its card says `waiting for the agent to fetch it. Send it a prompt.` when nothing else delivers them ([Turn the doorbell off for an agent](orchestration-delivery.md#turn-the-doorbell-off-for-an-agent)). When a deck release says it fixed your agent's version, update, set the key back to `true`, and restart the agent.

If the doorbell keeps running after you set the key to `false`, check that you restarted the agent from the deck after the change, and that none of the three variables is set to `1`, `true` or `on` in the daemon's environment, including a value `daemon install` saved: the variable wins over the file. A `config.toml` the deck can't use holds the doorbell off for all three agents ([A card says `waiting for the agent to fetch it. Send it a prompt.`](#a-card-says-waiting-for-the-agent-to-fetch-it-send-it-a-prompt)).
