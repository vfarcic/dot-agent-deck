# Installation, agent hooks and upgrading: internals

The published [Installation](../installation.md), [Agent Hooks](../agent-hooks.md) and [Upgrading](../upgrading.md) pages say what a user does and sees. Issue #2664's trim took the mechanisms below off them (CLAUDE.md rule 21). Read this before changing the behaviour, so the pages and the code move together. The hook installers' write safety, Codex trust pinning and binary resolution are in [Troubleshooting internals](troubleshooting-internals.md#hook-installers), and the trust policy for the binary a hook names in [Hook binary trust](hook-binary-trust.md).

## Which copy the hooks call

- **One entry per hook event.** The deck keeps one entry of its own per hook event, except where removing an extra one would move a user hook that follows it in the same rule: that entry is kept, and calls the same copy as the deck's main entry.
- **Switching copies happens in place.** Starting an installed copy of a newer release rewrites the deck's entries to call it, so there is still one set. Starting an older copy, another copy of the same release, or a copy from a temporary directory, a mounted disk image or a build directory leaves them alone.
- **A path containing a backslash** (`\`) on macOS and Linux is treated like a deleted copy: the hooks switch to another installed copy, and an install from such a path fails ([Troubleshooting → Agents](../troubleshooting-agents.md)).
- **The desktop app's bundled copy** never takes the hooks over from an installed CLI; the older-copy notice covers that case instead.
- **Starting an agent rewrites nothing that already works.** The start-time check repairs only hooks that call no copy or a deleted one, so starting an agent does not rewrite the user's settings file; adding a hook a newer agent version supports waits for a deck start or `hooks refresh`.
- **The OpenCode plugin and another copy.** A plugin that calls another installed copy keeps calling it, by the same rules as a deck start; when the plugin's contents are too old for this deck, the deck rewrites the contents and keeps that copy.

## The older-copy notice

- **TUI truncation order.** In a narrow terminal the path is shortened first, from the middle, then the other agents' names and the wording; the first agent and both versions are kept. A fix is never cut: a command too wide for the line is replaced by the upgrade-or-reinstall advice when that fits, and when neither fits whole the line shows the notice without a fix.
- **When a notice goes away.** A notice goes as soon as the copy it names sends an event as a current release. The deck re-reads the agents' hook settings every minute, so a notice whose copy the settings no longer name goes within about a minute. A notice about a copy the settings still name stays even while that copy has nothing to send (a Codex hook for an event that has not happened yet). A copy the agent's own settings do not name, such as one a project's settings call, is known only from its events, so its notice goes with one of the agent's events once that copy has sent nothing for at least five minutes. A hook that calls the deck by bare name (`dot-agent-deck`, no path) cannot be resolved until it sends an event; a copy too old to report its version then raises a notice naming the command as written, which goes once `hooks install` writes the full path. Restarting the daemon re-checks the same way.

## Antigravity started from a shell

An `agy` started from a shell inside a pane is read from its first prompt on, once its hook tells the deck that `agy` runs there. Once another agent's hook reports in that shell (for example Claude Code started after `agy` exits), the deck stops reading `agy`'s status report until the first prompt of the next `agy`. After an `agy` started from a shell quits, another program's output in that shell can still change its card until another agent runs there, which is why the user page says to start a fresh pane.

The experimental-support dialog's state file: when the deck cannot save it, starts and the user's choice still count in memory until the client quits, so a **Don't show again** that could not be saved holds until then.

## Upgrading

- **The dialog's plan is fixed when it opens.** The TUI's dialog keeps the plan it opened with, and **Upgrade** carries out exactly that plan even if a newer check finishes while it is open. After an upgrade, closing the dialog triggers another check.
- **The CLI's plan says the daemon is not restarted**, and that the next TUI start restarts a daemon running another version onto its own, asking first when agents are running.
- **The collector is checked like the CLI**: the checksum, the build provenance when `gh` can check it, and its version.
- **Paths that cannot be shown safely.** When the new copy's path cannot be shown safely in a command, the hooks result says to run `hooks install --agent claude-code` (or `hooks refresh`) "with the upgraded dot-agent-deck" instead of printing a command.
- **`pkexec` outcomes.** For the rows that say the install "may still be running", the deck either cannot stop the process behind the password prompt or cannot tell whether it ended, so it refuses to start that copy's install again until the app restarts.
- **Bootstrap.** The copy doing the upgrade runs `hooks refresh` and upgrades the collector, so the upgrade that first brings either feature in, made from a release without it, does neither.
- **Hook releases and messages.** Hooks from a release before 0.47 never ask for messages: when their events identify the agent, the card shows the too-old notice as soon as the agent starts, for Codex's hooks too, while the agent still gets its messages through the doorbell (`inbox fetch`) as long as the `dot-agent-deck` on its `PATH` is from the daemon's release. Hooks too old to carry the deck's hook capability token get no such notice.
- **Failure messages the user page summarises.** `docs/upgrading.md`'s failure table groups messages: the three `pkexec` "may still be running" variants (did not finish in time, cancelled but could not be stopped, exit could not be read), the "partly written" / "partly installed" pair, the two `brew upgrade … still reports v<old>` variants (tap not yet updated, and `brew update` failed), the four cancellation wordings (also reached by `SIGTERM` to `dot-agent-deck upgrade`), and the two disk-image-still-attached warnings (with and without a path that can be shown safely). Keep the grouping in step with the messages in the code.

## Agent hooks: smaller cases taken off the user page

- **OpenCode config directory.** `$XDG_CONFIG_HOME/opencode` falls back to `~/.config/opencode` also when `XDG_CONFIG_HOME` is empty or not an absolute path. Setting up the plugin removes the deck's own older copy from `~/.opencode`, which OpenCode 2 would otherwise refuse as a duplicate plugin.
- **OpenCode version probe.** Before it starts an OpenCode agent, the deck asks the OpenCode that the agent's command runs for its version, to start OpenCode 2 with `--standalone` and to report an unsupported version. A wrapper hides the version; the troubleshooting page says when the deck still knows it.
- **Startup log.** With logging on, the deck's log names each file a startup changed and the binary the hooks now call.
- **Older-copy notice wording.** A copy too old to report its version is named as one that "predates version reporting", and one that did not answer as one that "did not report its version". When an agent's hooks call more than one older copy, each has its own notice, and the TUI line shows the first and how many more.
