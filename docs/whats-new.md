# What's New

After you upgrade, DOT Deck (`dot-agent-deck`) shows a short list of what is new, changed and removed since the version you last ran, in the desktop app and the TUI, at each start until you dismiss it. To see it again later, press **Show what's new** in the desktop app's **Settings → What's new**, press `W` in the TUI's command mode, or run `dot-agent-deck whats-new` in a terminal.

## When the list appears

- **After an upgrade, until you dismiss it.** When you start a newer version, the desktop app opens the **What's new in DOT Deck** dialog and the TUI shows a line above its footer buttons. They come back at each start until you dismiss the list, and once you have, it does not come back on its own until the next upgrade. A first install shows nothing.
- **Closing the list dismisses it**, in both clients, however you opened it: at startup, from **Settings**, or with `W` in the TUI.
- **One list per machine.** The desktop app and the TUI share one record of what you have seen, so dismissing the list in one client hides it in the other too, until the next upgrade.
- **Skipped releases come together.** If you upgrade across several releases, or never dismissed an earlier list, the list covers every release since the version you last saw, newest first.
- **Removals are set apart.** Each release lists its new and changed items first, then its removals under **Removed**. A removal says what to use instead when there is something.
- **Starting an older version** shows nothing and changes nothing.

Each item names its documentation page, as `dot-agent-deck docs <page>`, which prints the page for the version you run.

## In the desktop app

The **What's new in DOT Deck** dialog opens over the Dashboard when the app starts after an upgrade. When the app has other notices to show at startup, it shows them one at a time.

- **Dismiss** (or `Esc`) closes the list and dismisses it until the next upgrade.
- **Ask your agent**, on any item, starts an agent that explains it (see [Ask your agent](#ask-your-agent)). The list stays open, so you can ask about several items, and a message confirms that the agent started and is on the dashboard. Each press starts one agent: the button waits until the start has answered.
- To see the list again, open **Settings** in the rail, choose **What's new** and press **Show what's new**. Settings closes and the list opens, even after you dismissed it. Closing it dismisses it again.

## In the TUI

When a list is due, a line above the footer buttons reads `What's new in DOT Deck v<version> since v<previous>.` with **[What's new W]** and **[Dismiss H]**. In command mode (`Ctrl+D` switches to it):

| Key | What it does |
| --- | --- |
| `W` | Open the list. It works at any time, including after you dismissed it, and from the Help overlay (`?`), which lists it. |
| `H` | Dismiss the line without opening the list. |

In the list, `j` and `k` (or the arrow keys) choose an item, `a` asks your agent about it, and `Esc`, `q` or **[Dismiss]** closes the list. Closing it dismisses it, however you opened it. `a` closes and dismisses it too, unlike the desktop app's dialog, because the new agent's pane takes the screen; press `W` to open the list again and ask about another item. `W` and `H` are the `whats_new` and `dismiss_whats_new` keys, which you can remap ([Keyboard Shortcuts](keyboard-shortcuts.md#customizing-keybindings)).

## Ask your agent

**Ask your agent** (the button in the desktop app, `a` in the TUI's list) starts a new agent in your home folder, running the deck's default agent: the configured `default_command`, or Claude Code when none is configured ([Configuration](configuration.md#configtoml-reference)). The agent is asked to read the item's page with `dot-agent-deck docs <page>` and explain what changed, how it affects you and whether you need to do anything. It appears on the dashboard like any other agent, and you can ask it follow-up questions there.

If the deck cannot tell where your home folder is (for example, `HOME` is not set in its environment), Ask your agent starts nothing and says so, in both clients, rather than starting the agent somewhere else.

In the desktop app, the agent starts on this machine's daemon. If the app is connected only to a remote daemon, it says `This app is not connected to the daemon on this machine, so no agent was started.`; choose **This machine** or **All daemons** in [Settings → Daemons](desktop/daemons.md) and try again.

## From the command line

`dot-agent-deck whats-new` prints the list in a terminal. It needs no running daemon, and running it never marks the list seen, so the clients still show it after an upgrade. Your agents can run it too.

```bash
dot-agent-deck whats-new                  # what changed since the version you ran before this one
dot-agent-deck whats-new --since v0.52.0  # what changed after v0.52.0, up to the version you run
dot-agent-deck whats-new --all            # every release up to the version you run
dot-agent-deck whats-new --json           # the same list, as JSON
```

With no flags, the list starts after the version you ran before this one: the version the desktop app or the TUI last ran, when you have not started this version in either of them yet, or else the version before that. When the version you ran before is not known, it covers the running version only.

The output names each release, newest first, with its new and changed items, then its removals, and each item's `dot-agent-deck docs <page>` command. When nothing falls in the range, it prints one line instead:

- `Nothing new since v<version>.` for a list that starts after a version (the default, or `--since`);
- `Nothing new in v<version>.` for the running version only;
- `No What's new entries yet.` for `--all` when there are no entries at all.

The desktop app's and the TUI's lists use the same first two lines when they open with nothing in range. `--since` accepts a version with or without the leading `v`, and cannot be combined with `--all`; an invalid version is an error.

`--json` prints `{"running": …, "range": …, "since": …, "releases": [{"version": …, "entries": [{"kind", "text", "page", "instead"}]}]}`, where:

- `range` says which releases the list covers: `since` (every release after `since`), `running` (the running version only) or `all` (`--all`);
- `kind` is `new`, `changed` or `removed`;
- `since` and `instead` are `null` when there is none, so `since` is `null` for both `running` and `all`.

## If something goes wrong

- **The list never appears after an upgrade.** It shows until it is dismissed: if you already dismissed it in the other client, or closed it there, it stays hidden. Open it with **Show what's new**, `W` or `dot-agent-deck whats-new`.
- **The list appears again after you dismissed it.** The record of what you saw could not be saved; the desktop app says why in a message. Check that your user can write to DOT Deck's configuration folder (`~/.config/dot-agent-deck/` on Linux and macOS).
- **Ask your agent starts nothing.** The message says why, for example that the desktop app is not connected to this machine's daemon, or that your home folder could not be found. Start the deck's daemon on this machine, start the client from an environment where `HOME` is set, or check your `default_command`.
