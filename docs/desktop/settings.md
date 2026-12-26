# Settings

**Settings**, in the rail on the left of the desktop app of DOT Deck (`dot-agent-deck`), opens the app's settings over the current screen, with these sections: **Appearance**, **Daemons**, **Zoom**, **Notifications**, **GitHub** and **What's new**, and **Substrate** when the app shows a deck installed in a cluster. Changes are saved to the [settings file](#the-settings-file) as you make them, and `Escape` closes it. **Daemons** is described on [Daemons](daemons.md), and **Substrate** on [Run Agents in Agent Substrate](../substrate.md); a deck's Substrate settings are stored with that deck's daemon, not in the settings file.

## Appearance

**System** (the default, following your operating system), **Light** or **Dark**. Agent terminals stay dark. The TUI uses your terminal's colours instead.

## Zoom

Scales the whole window. The levels are 75%, 90%, 100%, 110%, 125%, 150%, 175%, 200%, 250% and 300%; 100% is the default. Choose one in **Settings → Zoom**, or use the keys:

| Keys | Does |
| --- | --- |
| `Ctrl` or `⌘` with `=` or `+` | Zoom in one level |
| `Ctrl` or `⌘` with `-` | Zoom out one level |
| `Ctrl` or `⌘` with `0` | Back to 100% |

Either modifier works on every platform, also while an agent's terminal has focus (the keys are not passed to the agent). The TUI's `Ctrl+z` is different: it makes the focused pane fill the frame.

## Notifications

**Notify when a question waits** sets how long a question an agent asked (a permission prompt, a menu or a form) may wait unanswered before the app sends one notification for it: after 5, 10, 15, 30 or 60 minutes, or **Off**. The default is 10 minutes. The TUI has the same notification, set with `dot-agent-deck config set notifications.question_after_minutes <minutes>`; [When a question waits](../session-management.md#when-a-question-waits) describes both.

## GitHub

**Sign out of GitHub** ends the GitHub sign-in of the app's [pull request page](dashboard.md#read-a-pull-request-in-the-app); wait until it says `Signed out`. Your system browser's sign-in is not affected. If it says `Could not sign out`, or on macOS before 14 (Sonoma), where the button cannot sign out, sign out on GitHub's page itself (your avatar, then **Sign out**). The TUI opens pull requests in your system browser, so it has no such setting.

## What's new

**Show what's new** closes Settings and opens the What's new list, even after you dismissed it at startup. Closing it dismisses it, as closing the startup dialog does. [What's New](../whats-new.md) describes the list, Ask your agent and the TUI's and the command line's ways to open it.

## The settings file

The footer of **Settings** names the settings file: `~/.config/dot-agent-deck/desktop.toml`, beside the TUI's `config.toml`. Set `DOT_AGENT_DECK_DESKTOP_CONFIG` in the app's environment to use another file. You can edit it by hand while the app is closed. It holds:

| Table and key | Setting | Values | Default |
| --- | --- | --- | --- |
| `[appearance]` `mode` | Appearance | `"system"`, `"light"`, `"dark"` | `"system"` |
| `[zoom]` `level` | Zoom, as a scale factor | `0.75`, `0.9`, `1.0`, `1.1`, `1.25`, `1.5`, `1.75`, `2.0`, `2.5`, `3.0`; another number is rounded to the nearest of these | `1.0` |
| `[questions]` `notify` | Notifications: minutes a question waits before the app notifies you | a whole number of minutes; `0` is Off | `10` |
| `[endpoints]` `selection` | What the Dashboard's **Daemon** selector shows | `"local"` (This machine), `"all"` (All daemons), or a remote daemon's id | `"local"` |

Remote daemons are in `remotes.toml`, shared with the CLI ([Daemons](daemons.md)). [Configuration](../configuration.md#desktoptoml-reference) has the full reference. The TUI's `config.toml` and `keybindings.toml` do not affect the app; both clients share only the daemon's configuration, such as [`default_dir`](../configuration.md#set-the-directory-new-agents-start-browsing-in) and [`default_command`](../configuration.md#set-the-command-new-agents-start-with).

**If the file cannot be read** (invalid TOML, a refused value, a directory or symlink, or larger than 256 KiB), the footer says so, the app runs on default settings for this session and does not save over the file. Fix or remove it, then restart the app.

## Settings and keys left by voice control

The desktop app no longer has voice control. If you used it in an earlier version, the app removes the old `[voice]` table from the settings file the next time it saves a setting. It does not delete the API keys voice control stored in your operating system's keychain, under the service `dot-agent-deck-desktop` with the accounts `voice-intent` (the Commands key) and `voice-transcription` (the Speech key). To delete them:

- **macOS:** open **Keychain Access**, search for `dot-agent-deck-desktop`, and delete the items it finds (their accounts are `voice-intent` and `voice-transcription`).
- **Linux:** run `secret-tool clear service dot-agent-deck-desktop`. It removes both keys at once; the desktop app stored nothing else under that service. `secret-tool` comes with libsecret, and a keyring manager such as Seahorse works too.
- **Windows:** open **Credential Manager**, choose **Windows Credentials**, and remove the generic credentials whose names contain `dot-agent-deck-desktop`.

A key you never stored is simply not there.

## Keyboard shortcuts

The desktop app's shortcuts cannot be customised, and the TUI's command-mode keys ([Keyboard Shortcuts](../keyboard-shortcuts.md)) do not apply to it. `Ctrl+N`, `Ctrl+D` (leave an agent's terminal and go back to it) and the prompt-editing keys are the same in both clients.

| Keys | Where | Does |
| --- | --- | --- |
| `Ctrl+N` / `⌘N` | Dashboard, with no agent pane open and no text field focused | Opens [New agent](new-agent.md) |
| `Ctrl+D` | An agent's terminal | Moves the keyboard out of the terminal, so the app's keys (`Escape`, `Tab`, `[` `]` `n`, `?`) work again; the agent does not receive it |
| `Ctrl+D` | An agent pane, or the app after `Ctrl+D` left a terminal | Puts the keyboard back in that terminal |
| `Escape` | Agent pane, when you are not typing in its terminal (a pane opens with you typing; press `Ctrl+D` first) | Closes the pane and returns to the Dashboard |
| `⌘C` on macOS, `Ctrl+Shift+C` on Linux, `Ctrl+C` or `Ctrl+Shift+C` on Windows | An agent's terminal, with text selected | Copies the selected text. On Windows, `Ctrl+C` then clears the selection, so a second press interrupts the agent; plain `Ctrl+C` otherwise interrupts it |
| `Escape` | Settings | Closes Settings |
| `Escape` | New agent | Clears the directory filter; otherwise closes the dialog, keeping a draft |
| `Ctrl` / `⌘` with `=`, `+`, `-`, `0` | Everywhere | Zoom ([Zoom](#zoom)) |
| `j` `k` `l` `h` `Space` `/` `.` `q` | New agent's directory list | Move, open, go up, use, filter, show hidden, close (see [New agent → Directory](new-agent.md#directory)) |
| `←` `→` | New agent's Mode chips | Previous or next chip |

### Keys typed into an agent's terminal

Opening an agent's pane puts the keyboard in its terminal, unless the terminal is read-only or the pane opens on its **Card** tab. While you type in an agent's terminal, keys go to the agent as in the TUI: `Escape`, `Tab`, `Shift+Tab`, the arrows and `Ctrl` with a letter all reach it. Press `Ctrl+D`, as in the TUI, to move the keyboard out of the terminal so the app's keys work, and `Ctrl+D` again to type; the agent does not receive it. **Back to dashboard** also leaves the pane. The zoom keys and `⌘K` stay with the app.

For a new line without sending, press `Shift+Enter` or `Ctrl+J` (in Claude Code, OpenCode, Codex, Pi and Devin). `Ctrl+Enter` reaches the agent as is ([Shift+Enter or Ctrl+Enter sends the message](../troubleshooting-messages.md#shiftenter-or-ctrlenter-sends-the-message)).

#### Editing and pasting in an agent's prompt

The prompt answers to the TUI's text-editing shortcuts ([Editing an agent's prompt](../keyboard-shortcuts.md#editing-an-agents-prompt) has the table): `Home` / `End` or `⌘←` / `⌘→` for line start and end, `Ctrl+←` / `Ctrl+→` or `⌥←` / `⌥→` by word, `⌘⌫` to delete to line start, `Ctrl+Backspace` or `⌥⌫` and `Ctrl+Delete` or `⌥⌦` to delete a word. On Linux, `Super+←` arrives as a plain `←`; use `Home` and `End`.

Paste follows the computer you are typing on:

| macOS | Windows | Linux |
| --- | --- | --- |
| `⌘V` | `Ctrl+V` or `Ctrl+Shift+V` | `Ctrl+Shift+V` |

On macOS and Linux, `Ctrl+V` goes to the agent (Claude Code pastes an image with it).
