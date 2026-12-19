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
- **Ask your agent**, beside **Dismiss**, asks an agent about the whole list: it closes and dismisses the list and opens the **New agent** form, filled in for that agent (see [Ask your agent](#ask-your-agent)).
- To see the list again, open **Settings** in the rail, choose **What's new** and press **Show what's new**. Settings closes and the list opens, even after you dismissed it. Closing it dismisses it again.

## In the TUI

When a list is due, a line above the footer buttons reads `What's new in DOT Deck v<version> since v<previous>.` with **[What's new W]** and **[Dismiss H]**. In command mode (`Ctrl+D` switches to it):

| Key | What it does |
| --- | --- |
| `W` | Open the list. It works at any time, including after you dismissed it, and from the Help overlay (`?`), which lists it. |
| `H` | Dismiss the line without opening the list. |

The list shows every item in full. When it is taller than the terminal, its bottom border says how many rows are hidden above and below (`↑ 3 more · ↓ 12 more`); `j` and `k`, the arrow keys, `PageUp` and `PageDown` or the mouse wheel scroll it. `a` or **[Ask your agent a]** asks an agent about the whole list: it closes and dismisses the list and opens the **New Agent** form, filled in for that agent (see [Ask your agent](#ask-your-agent)). `Esc`, `q` or **[Dismiss H]** closes the list. Closing it dismisses it, however you opened it. `W` and `H` are the `whats_new` and `dismiss_whats_new` keys, which you can remap ([Keyboard Shortcuts](keyboard-shortcuts.md#customizing-keybindings)).

## Ask your agent

**Ask your agent** (the button beside **Dismiss** in the desktop app, `a` in the TUI's list) asks one agent about everything the list shows: every item of every release in it. It closes the list, which dismisses it, and opens the same New Agent form as any new agent, titled **Ask your agent about what's new** and with no mode to choose: no dispatcher, orchestration or schedule. The form is filled in, and you can change any field before you start:

- **Dir**: your home folder. When the deck cannot tell where that is (for example, `HOME` is not set in its environment), the directory a new agent usually starts in.
- **Name**: `whats-new`.
- **Command**: the deck's default agent: the configured `default_command`, or Claude Code when none is configured ([Configuration](configuration.md#configtoml-reference)). Left empty, it starts that same agent.

Starting it (**Create** in the desktop app; in the TUI, `Enter` on Command or **[Submit]**, with `Tab` to move between the fields) starts the agent with the list as its task. It is asked to read each item's page with `dot-agent-deck docs <page>` and to explain, release by release, what is new, what changed and what was removed, how it affects you, and whether you need to do anything. The agent then opens like any other new agent, and you can ask it follow-up questions there. Return to the dashboard the usual way: `Ctrl+D` in the TUI, **Dashboard** in the desktop app's rail.

Cancelling the form (**Cancel** or `Esc`) starts nothing. The list stays dismissed either way: open it again with **Show what's new** in the desktop app's **Settings → What's new**, or `W` in the TUI.

In the desktop app, the agent starts on this machine's daemon, the only one the form offers. If that daemon cannot take a new agent, the form says `Ask your agent starts its agent on the daemon on this machine, which cannot take a new agent now.`; start the deck's daemon on this machine, or choose **This machine** or **All daemons** in [Settings → Daemons](desktop/daemons.md), and try again.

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
- **Ask your agent starts nothing.** The New Agent form says why, as it does for any new agent. In the desktop app it may say that this machine's daemon cannot take a new agent: start the deck's daemon on this machine. In the TUI, a directory you typed that is not a folder keeps the form open and says so: fix the **Dir** field. Check your `default_command` if the agent starts and exits at once.
- **The form opens on another folder than your home folder.** The deck could not tell where your home folder is, for example because `HOME` is not set in the client's environment. Change **Dir** in the form, or start the client from an environment where `HOME` is set.
