# Keyboard Shortcuts

The TUI of DOT Deck (`dot-agent-deck`) is driven from the keyboard: press `Ctrl+D` to switch between typing into an agent's pane and command mode, then `?` in command mode to see every shortcut. Remap them in `~/.config/dot-agent-deck/keybindings.toml` ([Customizing Keybindings](#customizing-keybindings)).

Everything on this page is the TUI's, except [Editing an agent's prompt](#editing-an-agents-prompt), which works the same in both clients, and the desktop notes in [Scrolling back through a pane](#scrolling-back-through-a-pane) and [Copying text](#in-the-desktop-app). The desktop app's own shortcuts are on [Desktop app → Settings](desktop/settings.md#keyboard-shortcuts); `keybindings.toml` does not affect it. The help overlay (`?`) and the bottom button bar show your active keys.

## Modes

- **Command mode**: keys drive the deck. The chip at the far left of the bottom bar reads ` COMMAND `, the focused pane is dimmed, and a `COMMAND MODE — Ctrl+D to type` banner shows briefly.
- **Typing in a pane**: keys go to the program in the focused pane. The chip reads ` TYPING `.

`Ctrl+D` switches between them; in command mode plain `d` does too. In the desktop app, `Ctrl+D` likewise moves the keyboard out of an agent's terminal and back ([Keys typed into an agent's terminal](desktop/settings.md#keys-typed-into-an-agents-terminal)). From command mode, `v` opens [copy mode](#copy-mode) (chip ` COPY `).

## Mouse

The bottom bar's buttons are clickable and labelled with their shortcuts. A click selects a card, a double click focuses its pane, and a click in a pane focuses it. Tab headers, dialogs, the directory picker and forms respond to clicks. Drag across a pane to [copy text](#copying-text).

The wheel scrolls the focused pane while the pointer is inside it, and does nothing elsewhere. In command mode it scrolls the deck's copy of the pane's history; while typing, it goes to the agent if the agent turned on mouse reporting ([Scrolling back through a pane](#scrolling-back-through-a-pane)).

## Global Shortcuts

| Key | Action | Works in |
|---|---|---|
| `Ctrl+D` | Switch between command mode and the pane you came from | Both modes |
| `Ctrl+N` | New agent: directory picker, then the New Agent form | Both modes |
| `Ctrl+PageDown` / `Ctrl+PageUp` | Next / previous tab | Both modes |
| `Ctrl+W` | Close the selected pane, or a whole orchestration tab, after a confirmation (not the dashboard tab) | Command mode |
| `1`–`9` | Jump to card N and focus its pane | Command mode |
| `Ctrl+L` | Toggle the orchestration sidebar / pane split between 34/66 and 25/75, for every orchestration tab | Command mode, on an orchestration tab |
| `Ctrl+Z` | Zoom the focused pane to the whole frame; again to restore | Command mode, on the dashboard or an orchestration tab |
| `Ctrl+C` | In a pane: sent to the program. In command mode, the directory picker or the New Agent form: opens the [quit dialog](#dialogs) | Both modes |

While typing in a pane, unclaimed keys (such as `Ctrl+T`, `Ctrl+W`, `Ctrl+L`, `Ctrl+Z`) go to the program.

### Plain letters in command mode

In command mode a letter alone does what its chord does, and some letter commands also answer to `Ctrl` with that letter:

| Key | Same as |
|---|---|
| `d`, `w`, `z` | `Ctrl+D`, `Ctrl+W`, `Ctrl+Z` |
| `n` | `Ctrl+N`, except that it denies a permission request when the selected card shows **Needs Input** |
| `Ctrl+M`, `Ctrl+S`, `Ctrl+G`, `Ctrl+U`, `Ctrl+R` | `m` (Host of this deck), `s` (Schedules), `g` (Generate config), `u` (Upgrade), `r` (Rename) |

`l` stays **next tab** (the split keeps only `Ctrl+L`), and quitting is always `Ctrl+C`. While typing in a pane, letters and these chords go to the program. In a terminal that sends `Ctrl+M` as `Enter` (such as macOS Terminal.app) it opens the selected pane instead; Ghostty, kitty, WezTerm and iTerm2 with CSI u reporting tell them apart.

A letter or chord works only while its action keeps its default key and no other action uses it; remapping `new_pane` retires `n`, and `scroll_pane_up = "Ctrl+u"` takes `Ctrl+U` from the upgrade dialog.

### `Ctrl+W` closes only from command mode

While typing, `Ctrl+W` goes to the program (delete-word). In command mode it opens a confirmation that defaults to **Cancel**; **Close** stops the agent and removes its card. A dispatched unit also offers **Close, keep worktree**.

### `Ctrl+Z` zooms the focused agent pane

In command mode, on the dashboard or an orchestration tab, `Ctrl+Z` gives the focused pane the whole frame and its title gains `[Z]`; again restores the layout. Hidden panes keep running ([Zooming the focused pane](orchestration.md#zooming-the-focused-pane)). `1`–`9` while zoomed switch the zoom to that card. Zoom is per tab and not saved. In a pane, `Ctrl+Z` goes to the program.

## Tab Navigation

| Key | Action | Works in |
|---|---|---|
| `Ctrl+PageDown` | Next tab | Both modes |
| `Ctrl+PageUp` | Previous tab | Both modes |
| `Tab` / `Right` / `l` | Next tab | Command mode |
| `Shift+Tab` / `Left` / `h` | Previous tab | Command mode |

## Dashboard

Command mode (press `Ctrl+D` first if you are typing in a pane).

| Key | Action |
|---|---|
| `j` / `Down`, `k` / `Up` | Select the next / previous card (wraps) |
| `1`–`9` | Jump to card N and focus its pane |
| `Enter` | Focus the selected card's pane |
| `PageUp` / `PageDown` | Scroll the focused pane back / forward |
| `/`, `Esc` | Filter cards, clear the filter |
| `r` | Rename the selected agent |
| `g` | Ask the selected agent to generate or update `.dot-agent-deck.toml` for its directory ([Quick setup](orchestration.md#quick-setup)). In the desktop app: **Generate config** in the agent's pane |
| `s` or `S` | Open the [Schedules](scheduled-tasks.md) manager |
| `o` | Open the selected agent's [pull request](session-management.md#pull-request-badge) in your browser (`$BROWSER` when set); with no browser, the status line shows its address. In the desktop app: click the badge |
| `m` | Open the **Host of this deck** overlay ([Session Management](session-management.md#check-the-machine-a-deck-runs-on)) |
| `u` | Open the [upgrade dialog](upgrading.md#upgrade-from-the-tui) while the footer shows an update notice; attached to a deck in a cluster, [upgrade that deck](remote-kubernetes.md#upgrade-a-deck-in-a-cluster) through Helm |
| `a` / `c` | While the footer says the deck restarted: list the agents it stopped / dismiss the notice ([Troubleshooting](troubleshooting.md#the-deck-restarted-and-its-agents-disappeared)) |
| `T` | Send the selected agent its [saved task](interrupted-work.md#send-saved-task) after a restart |
| `y` / `n` | Approve / deny a permission request when the selected card shows **Needs Input** (otherwise `n` starts a new agent) |
| `v` | Open [copy mode](#copy-mode) |
| `I` / `X` | Open the [Interrupted work](interrupted-work.md) list / hide the row that counts its items |
| `?` | Toggle the help overlay |

### Scrolling back through a pane

`PageUp` / `PageDown` and the wheel scroll the focused pane in **command mode**; while you type, they go to the program.

#### How far back you can scroll depends on the agent

- **Agents that keep their own transcript and handle the mouse** (Claude Code with `"tui": "fullscreen"`, Codex, OpenCode, Pi): scroll while typing in the pane, and the agent scrolls its own history. Command mode has nothing to scroll.
- **Agents that write into the terminal** (Claude Code's default interface): the deck keeps the history, and command mode scrolls it.
- **Agents that redraw in place without a transcript**: there is no history; command mode briefly shows `Nothing to scroll — this pane has no scrollback to move through`.
- **A full-screen program or dialog** (a picker, an editor): scrolling does nothing until it closes.

In the desktop app, `PageUp` / `PageDown` go to the agent; the wheel goes to an agent that handles the mouse and otherwise scrolls the history, as `Shift+PageUp` / `Shift+PageDown` do.

## Copying text

### With the mouse

Drag across text in any pane, in either mode, to select and copy it on release; a double click copies a word and a triple click a paragraph. The highlight stays until your next click, typing into the pane, a tab switch or new output over it.

The status line says where the text went: `Copied to clipboard`, or `Sent to terminal clipboard (OSC 52)`, normal over ssh. `clipboard write still pending` or `Clipboard write not confirmed yet` means it may still land, so paste to check. [Troubleshooting → Copy and paste](troubleshooting.md#copy-and-paste) lists every message.

### Copy mode

Copy mode selects text with the keyboard, including text scrolled off the top, for when your mouse does not reach the deck. Press `v` in command mode: the chip reads ` COPY `, a cursor appears, and the pane stops moving until you leave. Nothing you type reaches the agent.

| Key | Action |
|---|---|
| Arrow keys / `h` `j` `k` `l` | Move the cursor |
| `PageUp` / `PageDown` | Page through the history |
| `g` / `G` | Top of the history / bottom of the pane |
| `v` / `Space` | Start the selection at the cursor (again to drop it) |
| `y` / `Enter` | Copy the selection and leave |
| `Esc` / `q` | Leave without copying |

You can rebind the key that opens it (`copy_mode`); the keys inside are fixed.

### In the desktop app

There is no copy mode: drag across an agent's output and copy with `Ctrl+Shift+C` on Linux and Windows or `Cmd+C` on macOS; agents that handle the mouse copy on release ([Desktop app → Dashboard](desktop/dashboard.md#the-agent-pane)).

## Editing an agent's prompt

While you type in an agent's prompt, in the [desktop app](desktop/settings.md#editing-and-pasting-in-an-agents-prompt) or the TUI, these shortcuts work the same in Claude Code, Codex, OpenCode and Pi on macOS, Linux and Windows (unchecked in Antigravity):

| To | Press |
| --- | --- |
| Go to the start / end of the line | `Home` / `End`, or `⌘←` / `⌘→` |
| Move one word left / right | `Ctrl+←` / `Ctrl+→`, or `Alt+←` / `Alt+→` (`⌥←` / `⌥→` on a Mac) |
| Delete to the start of the line | `⌘⌫` |
| Delete the previous word | `Ctrl+Backspace`, or `Alt+Backspace` (`⌥⌫`) |
| Delete the next word | `Ctrl+Delete`, or `Alt+Delete` (`⌥⌦`, `fn+⌥⌫` on a laptop keyboard) |

`⌘` is the Windows key on Windows and Super on Linux. Your system may keep some of these chords (macOS switches Spaces on `Ctrl+←` / `Ctrl+→`; Windows and Linux desktops arrange windows on `⌘`+arrow), and on Linux the desktop app cannot see Super, so use `Home` and `End`. "Line" is the line the cursor is on. In OpenCode, word-right lands on the next word's start, and deleting the next word removes the space after it.

Other `Home`/`End`/`Delete`/`Backspace` combinations go to the agent as pressed. Paste is your platform's: in the desktop app `⌘V` on macOS, `Ctrl+V` or `Ctrl+Shift+V` on Windows, `Ctrl+Shift+V` on Linux; in the TUI, your terminal's paste key. Elsewhere `Ctrl+V` goes to the agent (Claude Code pastes an image with it). On macOS and Linux, when your terminal marks pasted text as a paste (bracketed paste), the TUI drops one longer than 8 MiB and says so (`Paste dropped: it is longer than 8 MiB`): save the text to a file and give the agent its path.

### In the TUI: what your terminal passes on

The TUI acts on these keys only if your terminal passes them on. Where one does nothing, or moves or deletes one character, set your terminal up:

- **`⌘←`, `⌘→`, `⌘⌫` on macOS.** Ghostty needs no setup. iTerm2: **Settings → Profiles → Keys → Key Mappings → Presets → Natural Text Editing** (which also sets up `⌥←`, `⌥→`, `⌥⌫`, `⌥⌦`). Elsewhere, bind them to send `Ctrl+A` (`0x01`), `Ctrl+E` (`0x05`) and `Ctrl+U` (`0x15`).
- **`⌥←`, `⌥→`, `⌥⌫` on macOS** need Option as Alt (Meta): in iTerm2 set **Left Option key** to **Esc+**; in Terminal.app tick **Use Option as Meta key**.
- **`Ctrl+Backspace`** needs the enhanced ("kitty") keyboard protocol, which the TUI turns on in kitty, Ghostty, foot, Alacritty 0.13+, iTerm2, Windows Terminal 1.25+ and WezTerm with `enable_kitty_keyboard = true` (not in GNOME Terminal, Konsole or tmux). Otherwise press `Ctrl+W` or `Alt+Backspace`, or bind `Ctrl+Backspace` to send `Ctrl+W` (`0x17`):
  - Windows Terminal (`settings.json`, `actions`): `{ "command": { "action": "sendInput", "input": "\u0017" }, "keys": "ctrl+backspace" }`
  - Alacritty: `[keyboard]` `bindings = [{ key = "Backspace", mods = "Control", chars = "\u0017" }]`
  - foot: under `[text-bindings]`, `\x17 = Control+BackSpace`
  - Konsole: in a copy of the profile's keyboard layout, `key Backspace +Control : "\x17"`
- **`⌘` chords on Linux and Windows** reach the TUI only from a terminal using the enhanced protocol, such as kitty; elsewhere use `Home`, `End` and the `Ctrl` chords.

**Check it worked:** type a few words into the agent's prompt without sending, press `Ctrl+Backspace` or `Alt+Backspace` (`⌥⌫`), and the last word disappears.

## Directory Picker

Opened by `Ctrl+N` and by schedule authoring.

| Key | Action |
|---|---|
| `j` / `Down`, `k` / `Up` | Select the next / previous directory (wraps) |
| `l` / `Right` / `Enter` | Open the selected directory; in one with no subdirectories, choose it |
| `h` / `Left` / `Backspace` | Go up one level |
| `Space` | Choose the directory you are in |
| `/` | Filter (case-insensitive); `Enter` keeps the filter |
| `Esc` | Clear the filter; with no filter, cancel |
| `q` | Cancel (also while filtering) |
| `Ctrl+C` | Open the quit dialog |

## New Agent Form

| Key | Action |
|---|---|
| `Tab` / `Shift+Tab` | Next / previous field |
| `Left` / `Right` or `h` / `l` | On **Mode**: cycle `dispatcher`, `No mode`, the directory's orchestrations and `schedule`. The form opens on `dispatcher` in a git repository and on `No mode` otherwise |
| `Enter` | Next field; on the last field, submit |
| `Esc` | Cancel |
| `Ctrl+C` | Open the quit dialog |

## Dialogs

In each dialog, `Up` / `Down` (or `k` / `j`) choose, `Enter` confirms, and a button you click does the same as its key.

| Dialog | Opened by | Keys |
|---|---|---|
| **Filter** | `/` | Type to narrow · `Enter` keeps and closes · `Esc` clears and closes |
| **Rename** | `r` | `Enter` confirms (an empty name restores the default) · `Esc` cancels |
| **Generate config** | `g` (`[Generate g]` / `[Update g]`) | **Yes** asks the agent to write or update `.dot-agent-deck.toml`; **No** sends nothing · `Esc` cancels ([Quick setup](orchestration.md#quick-setup)) |
| **Quit** | `Ctrl+C` in command mode, or `[Quit Ctrl+C]` | **Detach** (default) keeps the agents running; **Stop** stops them and the daemon, asking again while agents run; **Cancel** · `Esc` dismisses · `Ctrl+C` again leaves at once ([Resuming Sessions](session-management.md#resuming-sessions)) |
| **Close confirmation** | `Ctrl+W`, `[Close]`, or a tab's `[×]` | **Cancel** (default), **Close**, and for a dispatched unit **Close, keep worktree** · `Esc` dismisses. If a pane refuses to stop, the tab is kept |
| **Upgrade** | `u`, or a click on the update notice | **Cancel** (default) or **Upgrade**, one copy at a time · `PageUp` / `PageDown` scroll the plan, which must be read in full · `Esc` closes ([Upgrade from the TUI](upgrading.md#upgrade-from-the-tui)) |
| **Review project commands** | Starting or restoring an orchestration you have not approved as its file now reads | `a` approves and starts (or restores) it · `Esc` cancels · `Up` / `Down`, `PageUp` / `PageDown` scroll. `Enter` does not approve ([Approving Project Commands](project-trust.md)) |
| **Review project commands** (opened by the deck) | The deck refused an unapproved orchestration for a `dispatch`, a schedule, `delegate`, `pane restart` or `pane spawn` | `a` approves; the refused attempt starts when retried · `Esc` denies until the deck restarts · keys are ignored briefly after it appears ([Answering the deck's request](project-trust.md#answering-the-decks-request)) |
| **Star prompt** | About once every 10 launches, until dismissed | `s` opens the repository to star it · `l` or `Esc` later · `d` never; shared with the desktop app ([The star reminder](desktop/index.md#the-star-reminder)) |
| **Help overlay** | `?` | `?`, `Esc` or `q` closes |
| **Host of this deck** | `m` (or `Ctrl+M`) | `Esc`, `q`, `m` or `Ctrl+M` closes |
| **Restart notice** | `a`, or `[Agents]` in the footer | `PageUp` / `PageDown` scroll · `c` dismisses the notice · `Esc`, `q` or `a` closes · `I` opens **Interrupted work** |
| **Interrupted work** | `I`, or `[Show I]` | `Enter` opens an item's details (`n` / `p` page its reports) · `r` reclaims after a `y` / `n` question · `d` dismisses one, `D` all · `Esc` or `q` goes back · `X` hides the row ([Interrupted Work](interrupted-work.md)) |
| **What's new** | `W`, or `[What's new W]` on the line shown after an upgrade | `j` / `k`, the arrow keys or `PageUp` / `PageDown` scroll · `a` or **[Ask your agent a]** closes the list and opens the New Agent form to ask an agent about all of it · `Esc`, `q`, `W`, `H` or **[Dismiss H]** closes the list and dismisses it until the next upgrade ([What's New](whats-new.md#in-the-tui)) |

The Quit, Close, Stop and configuration confirmations discard keys typed ahead before they opened. A choice or button the terminal cannot show in full cannot be chosen: press `Esc` or make the terminal larger. The Schedules manager's delete confirmation, the star prompt and the directory picker lack that protection, so enlarge a tiny terminal before answering them.

### Pasting into a text field

In the TUI, your terminal's paste key puts text into the dashboard filter, the **Rename** field, the directory picker's filter, and the **Name** and **Command** of the New Agent form. Line breaks become spaces, and nothing is submitted until you press `Enter`. With no text field open, a paste does nothing. The desktop app's text fields take your platform's usual paste key.

## Customizing Keybindings

Remap shortcuts in an optional file, `~/.config/dot-agent-deck/keybindings.toml`. `DOT_AGENT_DECK_KEYBINDINGS` overrides the path. The TUI reads it when it starts, so restart the TUI after editing; each TUI reads its own file.

The file has two tables, `[global]` and `[dashboard]`, each mapping an action name to a key. List only what you change.

### Example

```toml
# ~/.config/dot-agent-deck/keybindings.toml
[global]
toggle_orchestration_split = "Alt+Shift+s"   # move it off Ctrl+l
toggle_zoom = "Ctrl+Alt+z"                   # move zoom off Ctrl+z
new_pane = ""                                # unbind New Agent

[dashboard]
help = "F1"                                  # help on F1 instead of ?
```

**Check:** start `dot-agent-deck`. Problems are printed before the dashboard opens, prefixed `keybindings (<path>):` or `Invalid keybindings at <path>:`; `?` and the bottom bar show the new keys.

### Key notation

- **Modifiers:** `Ctrl+` (or `Control+`), `Alt+`, `Shift+`, in any order, for example `Alt+Shift+t`.
- **Named keys:** `Enter`, `Esc` (or `Escape`), `Tab`, `Space`, `Up`, `Down`, `Left`, `Right`, `Backspace`, `Delete` (or `Del`), `Home`, `End`, `PageUp`, `PageDown`, `Insert`, `F1`–`F12`.
- **Any single character:** `a`, `Z`, `1`, `/`, `?` and so on.
- **Unbound:** `""` disables the action.

Names are case-insensitive. With `Ctrl` or `Alt`, a letter's case is ignored (use `Shift+` for a shifted chord); without them, an uppercase letter is the shifted key (`D` equals `Shift+d`).

### Actions and defaults

`[global]`:

| Action | Default | Action performed | Works in |
|---|---|---|---|
| `dashboard` | `Ctrl+d` | Switch between command mode and the pane | Both modes |
| `new_pane` | `Ctrl+n` | New agent | Both modes |
| `close_pane` | `Ctrl+w` | Close the selected agent or orchestration tab, with confirmation | Command mode |
| `toggle_orchestration_split` | `Ctrl+l` | Toggle the orchestration split between 34/66 and 25/75 | Command mode, orchestration tab |
| `toggle_zoom` | `Ctrl+z` | Zoom the focused pane; again to restore | Command mode, dashboard or orchestration tab |
| `jump_1` … `jump_9` | `1` … `9` | Jump to card N and focus its pane | Command mode |

`[dashboard]` (command mode):

| Action | Default | Action performed |
|---|---|---|
| `move_down` / `move_up` | `j` / `k` | Select the next / previous card |
| `move_left` / `move_right` | `h` / `l` | Previous / next tab |
| `filter` / `clear_filter` | `/` / `Esc` | Filter cards / clear the filter |
| `rename` | `r` | Rename the selected agent |
| `help` | `?` | Toggle the help overlay |
| `focus_pane` | `Enter` | Focus the selected card's pane |
| `approve_permission` / `deny_permission` | `y` / `n` | Approve / deny a pending permission request |
| `generate_config` | `g` | Generate `.dot-agent-deck.toml` |
| `open_scheduled_tasks` | `s` | Open the Schedules manager |
| `open_pull_request` | `o` | Open the selected agent's pull request |
| `open_upgrade` | `u` | Open the upgrade dialog |
| `upgrade_all_daemons` | `U` | Upgrade every remote daemon older than this TUI ([Upgrading a Remote](remote-upgrade.md#upgrade-every-remote-at-once)); attached to a deck in a cluster, every deck in a cluster on this computer's list ([Upgrade a deck in a cluster](remote-kubernetes.md#upgrade-a-deck-in-a-cluster)) |
| `scroll_pane_up` / `scroll_pane_down` | `PageUp` / `PageDown` | Scroll the focused pane back / forward |
| `host_metrics` | `m` | Open the Host of this deck overlay |
| `substrate_connection` | `,` | Open the [Substrate connection](substrate.md#the-settings) form |
| `blocked_hosts` | `b` | Open the selected agent's [Blocked hosts](substrate-credentials.md#when-an-agent-is-blocked) list, for an agent in Substrate |
| `review_approval` | `p` | On a deck in a cluster, open the review of a [start that waits for approval](substrate-teams.md#what-asks-you-again-and-what-is-only-listed) |
| `start_again` | `t` | On a deck in a cluster, [start the selected agent again](remote-kubernetes-troubleshooting.md#when-an-agent-does-not-start), one that did not start |
| `add_deck` | `A` | Open [Add a deck](remote-kubernetes.md#add-a-deck-in-a-cluster), to add a deck on another machine or in a Kubernetes cluster |
| `remove_deck` | `D` | Attached to a deck in a cluster: [remove it](remote-kubernetes.md#remove-a-deck-in-a-cluster), after one confirmation |
| `restart_notice` / `dismiss_restart_notice` | `a` / `c` | Show / dismiss the restart notice |
| `copy_mode` | `v` | Open copy mode |
| `interrupted_work` / `hide_interrupted_work` | `I` / `X` | Open the [Interrupted work](interrupted-work.md) list / hide its row |
| `send_saved_task` | `T` | Send the selected agent its [saved task](interrupted-work.md#send-saved-task) |
| `whats_new` / `dismiss_whats_new` | `W` / `H` | Open the What's new list (what changed since the version you ran before) / dismiss its footer hint |

Not remappable, and working alongside your bindings: `Down` / `Up` for cards, `Tab` / `Shift+Tab` / `Left` / `Right` for tabs, `Ctrl+PageUp` / `Ctrl+PageDown`, `S` for Schedules, and `Ctrl+C`, which always opens the quit dialog from command mode.

Rebinding an action retires its default key (after `scroll_pane_up = "Ctrl+u"`, `PageUp` does nothing in command mode), its [plain letter](#plain-letters-in-command-mode) or its `Ctrl` form.

### Problems in the file

| Problem | Result |
|---|---|
| No file | All defaults. |
| Not valid TOML | `Invalid keybindings at <path>: …` on stderr, all defaults; the TUI still starts. |
| Unknown table, or unknown action name | Warning; that table or line is ignored. |
| A key the notation does not recognise | Warning; that action keeps its default. |
| An action bound to `Ctrl+C` | Warning; that action is left unbound. |
| Two actions on one key (including another action's default) | Warning; the action listed first in [Actions and defaults](#actions-and-defaults) keeps it, the other is unbound. |
| `action = ""` | That action is unbound. |
