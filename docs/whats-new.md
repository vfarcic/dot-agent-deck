# What's New

After you upgrade, DOT Deck (`dot-agent-deck`) shows a short list of what was removed, what is new and what changed since the version you last ran, in the desktop app and the TUI, at each start until you dismiss it. To see it again later, press **Show what's new** in the desktop app's **Settings → What's new**, press `W` in the TUI's command mode, or run `dot-agent-deck whats-new` in a terminal.

## When the list appears

- **After an upgrade, until you dismiss it.** When you start a newer version, the desktop app opens the **What's new in DOT Deck** dialog and the TUI shows a line above its footer buttons. They come back at each start until you dismiss the list, and once you have, it does not come back on its own until the next upgrade. A first install shows nothing.
- **Closing the list dismisses it**, in both clients, however you opened it: at startup, from **Settings**, or with `W` in the TUI.
- **One list per machine.** The desktop app and the TUI share one record of what you have seen, so dismissing the list in one client hides it in the other too, until the next upgrade.
- **Skipped releases come together.** If you upgrade across several releases, or never dismissed an earlier list, the list covers every release since the version you last saw, newest first.
- **A list you open again can be shorter.** Once dismissed, it starts after the version you ran before this one, even when the list you dismissed went further back. `dot-agent-deck whats-new --since <version>` lists every release after the version you name.
- **Removals come first.** Each release lists its removals under **Removed**, then its other items under **New and changed**. A removal says what to use instead when there is something. A release with nothing removed has only **New and changed**.
- **Starting an older version** shows nothing and changes nothing.

Each item names its documentation page, as `dot-agent-deck docs <page>`, which prints the page for the version you run.

## In the desktop app

The **What's new in DOT Deck** dialog opens over the Dashboard when the app starts after an upgrade. When the app has other notices to show at startup, it shows them one at a time. The dialog takes no key or click until you pause for a moment, so typing already under way when it opens cannot dismiss it.

- **Dismiss** (or `Esc`) closes the list and dismisses it until the next upgrade.
- **Ask your agent**, beside **Dismiss**, asks an agent about the whole list: it closes and dismisses the list and opens the **New agent** form, showing only the agent command (see [Ask your agent](#ask-your-agent)).
- To see the list again, open **Settings** in the rail, choose **What's new** and press **Show what's new**. Settings closes and the list opens, even after you dismissed it. Closing it dismisses it again.

## In the TUI

When a list is due, a line above the footer buttons reads `What's new in DOT Deck v<version> since v<previous>.` with **[What's new W]** and **[Dismiss H]**. In command mode (`Ctrl+D` switches to it):

| Key | What it does |
| --- | --- |
| `W` | Open the list. It works at any time, including after you dismissed it, and from the Help overlay (`?`), which lists it. |
| `H` | Dismiss the line without opening the list. |

The list shows every item in full. When it is taller than the terminal, its bottom border says how many rows are hidden above and below (`↑ 3 more · ↓ 12 more`); `j` and `k`, the arrow keys, `PageUp` and `PageDown` or the mouse wheel scroll it. `a` or **[Ask your agent a]** asks an agent about the whole list: it closes and dismisses the list and opens the **New Agent** form, showing only the agent command (see [Ask your agent](#ask-your-agent)). `Esc`, `q` or **[Dismiss H]** closes the list. Closing it dismisses it, however you opened it. `W` and `H` are the `whats_new` and `dismiss_whats_new` keys, which you can remap ([Keyboard Shortcuts](keyboard-shortcuts.md#customizing-keybindings)).

## Ask your agent

**Ask your agent** (the button beside **Dismiss** in the desktop app, `a` in the TUI's list) asks one agent about everything the list shows: every item of every release in it. It closes the list, which dismisses it, and opens the New Agent form, titled **Ask your agent about what's new** and showing one field, **Command**. Command is filled in with the configured `default_command` ([Configuration](configuration.md#configtoml-reference)). When none is configured, it is the command last started from a New Agent form, if that starts an agent DOT Deck knows, or else Claude Code. You can change it; left empty, it starts the agent it was filled in with. The agent is named `whats-new` and starts with no mode: no dispatcher, orchestration or schedule. It starts in an empty folder DOT Deck keeps for it, `whats-new-agent` in DOT Deck's configuration folder (`~/.config/dot-agent-deck/` on Linux and macOS, `%APPDATA%\dot-agent-deck\` on Windows), not in one of your projects.

Starting it (**Create agent** in the desktop app; `Enter` or **[Submit]** in the TUI) starts the agent with the list as its task. It is asked to read each item's page with `dot-agent-deck docs <page>` and to explain, release by release in the list's order, what was removed, what is new and what changed, how it affects you, and whether you need to do anything. The agent then opens like any other new agent, and you can ask it follow-up questions there. Return to the dashboard the usual way: `Ctrl+D` in the TUI, the **×** (**Back to dashboard**) at the top right of the agent's view in the desktop app.

**The agent may ask you something before it explains anything**, and waits until you answer. Claude Code can ask two questions:

1. **Whether to trust its folder**, the first time only. **No, exit** is selected, and pressing `Enter` on it ends the agent, so choose **Yes, I trust this folder**. The folder is the empty one above. Until you answer, the agent's card shows **Needs Input** with `Trust this folder?`.
2. **Whether it may run `dot-agent-deck docs`**, which only prints DOT Deck's documentation. Choose **Yes, and don't ask again for: dot-agent-deck docs \***, which covers the other pages too.

Cancelling the form (**Cancel** or `Esc`) starts nothing. The list stays dismissed either way: open it again with **Show what's new** in the desktop app's **Settings → What's new**, or `W` in the TUI.

In the desktop app, the agent starts on this machine's daemon, the only one this form uses. If that daemon cannot take a new agent, the form says `Ask your agent starts its agent on the daemon on this machine, which cannot take a new agent now.`; start the deck's daemon on this machine, or choose **This machine** or **All daemons** in [Settings → Daemons](desktop/daemons.md), and try again. In the TUI, a deck installed in a cluster ([Run a Deck in a Kubernetes Cluster](remote-kubernetes.md)) cannot start this agent, and the form says so: use the desktop app, or `dot-agent-deck whats-new` in a terminal.

## From the command line

`dot-agent-deck whats-new` prints the list in a terminal. It needs no running daemon, and running it never marks the list seen, so the clients still show it after an upgrade. Your agents can run it too.

```bash
dot-agent-deck whats-new                  # what changed since the version you ran before this one
dot-agent-deck whats-new --since v0.52.0  # what changed after v0.52.0, up to the version you run
dot-agent-deck whats-new --all            # every release up to the version you run
dot-agent-deck whats-new --json           # the same list in the same order, as JSON
```

With no flags, the list starts after the version you ran before this one: the version the desktop app or the TUI last ran, when you have not started this version in either of them yet, or else the version before that. When the version you ran before is not known, it covers the running version only.

The output names each release, newest first, with its removals, then its new and changed items, and each item's `dot-agent-deck docs <page>` command. When nothing falls in the range, it prints one line instead:

- `Nothing new since v<version>.` for a list that starts after a version (the default, or `--since`);
- `Nothing new in v<version>.` for the running version only;
- `No What's new entries yet.` for `--all` when there are no entries at all.

The desktop app's and the TUI's lists use the same first two lines when they open with nothing in range. `--since` accepts a version with or without the leading `v`, and cannot be combined with `--all`; an invalid version is an error.

`--json` prints `{"running": …, "range": …, "since": …, "releases": [{"version": …, "entries": [{"kind", "text", "page", "instead"}]}]}`, where:

- `range` says which releases the list covers: `since` (every release after `since`), `running` (the running version only) or `all` (`--all`);
- `kind` is `new`, `changed` or `removed`;
- `since` and `instead` are `null` when there is none, so `since` is `null` for both `running` and `all`.

## Startup notices

A release can carry a notice: a short text about something to know before you rely on it, such as support for a system that is still a preview. When there is one for your system, the desktop app and the TUI show it in a **Notice from DOT Deck** dialog when they start, on a first install too, and before anything about What's new. Most releases carry none.

| In the desktop app | In the TUI | What it does |
| --- | --- | --- |
| `Esc` or **Dismiss** | `Esc` or **[Dismiss Esc]** | Close the notice until the next start. |
| `d` or **Don't show again** | `d` or **[Don't show again d]** | Hide this notice for good, in both clients on this machine. A different notice in a later release still shows. |
| Click a link | Click a link, or `Tab` to it and press `Enter` | Open it in your browser. The notice stays open. |

In the TUI, `j` and `k`, the arrow keys, `PageUp` and `PageDown` or the mouse wheel scroll a notice taller than the terminal. The notice takes no answer for its first moment on screen, so typing already under way cannot close it.

To never be shown a notice, set `DOT_AGENT_DECK_STARTUP_NOTICE=0` where the client starts ([Environment variables](configuration-environment.md#features)). If a notice you hid comes back with the same text, DOT Deck could not save that: check that your user can write to its configuration folder (`~/.config/dot-agent-deck/` on Linux and macOS, `%APPDATA%\dot-agent-deck\` on Windows).

## If something goes wrong

- **The list never appears after an upgrade.** It shows until it is dismissed: if you already dismissed it in the other client, or closed it there, it stays hidden. Open it with **Show what's new**, `W` or `dot-agent-deck whats-new`.
- **The list appears again after you dismissed it.** The record of what you saw could not be saved; the desktop app says why in a message. Check that your user can write to DOT Deck's configuration folder (`~/.config/dot-agent-deck/` on Linux and macOS).
- **The agent ended as soon as it started.** If it asked whether to trust its folder, **No, exit** was chosen. Open the list again and choose **Yes, I trust this folder**.
- **Ask your agent starts nothing.** The New Agent form says why, as it does for any new agent. In the desktop app it may say that this machine's daemon cannot take a new agent: start the deck's daemon on this machine. Check your `default_command` if the agent starts and exits at once.
- **The form says DOT Deck could not create or use its folder.** It reads `Ask your agent did not start: DOT Deck could not create or use the folder it starts the agent in.` and starts nothing. Check that your user can write to DOT Deck's configuration folder (`~/.config/dot-agent-deck/` on Linux and macOS), that nothing but a folder is named `whats-new-agent` there, and, on Linux and macOS, that `HOME` names your home folder where the TUI or the desktop app was started. Meanwhile, each item's `dot-agent-deck docs <page>` still prints its page.
