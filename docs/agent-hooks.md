# Agent Hooks

DOT Deck (`dot-agent-deck`) learns each agent's status (Thinking, Working, Needs Input, and so on) from hooks or plugins it installs into that agent's own configuration. It installs them by itself when the TUI or the daemon starts and before it starts an agent, so usually there is nothing to do; `dot-agent-deck hooks install --agent <agent>` installs them by hand and `dot-agent-deck hooks refresh` checks them all. The desktop app and the TUI use the same hooks.

## What is installed for each agent

Whenever the TUI or the daemon starts, it installs the hooks for each agent it detects:

| Agent | Installed when | What is written |
|---|---|---|
| Claude Code | `~/.claude` exists | Hook entries in `~/.claude/settings.json`. The `StopFailure` hook (for **Error** and **Blocked**) and `PostToolUseFailure` only when `claude --version` reports 2.1.78 or newer. |
| OpenCode | `$XDG_CONFIG_HOME/opencode` (default `~/.config/opencode`), `~/.opencode` or `$OPENCODE_CONFIG_DIR` exists, and every time the deck starts an OpenCode agent | The plugin `plugin/dot-agent-deck.js` in `$XDG_CONFIG_HOME/opencode` (and in `$OPENCODE_CONFIG_DIR` when it exists), plus `dot-agent-deck-tui.js` and `plugins/dot-agent-deck-tui/` for OpenCode's interface. See [OpenCode 1.x and 2.x](#opencode-1x-and-2x). |
| Codex | `codex` is on the daemon's `PATH` | Hooks in `$CODEX_HOME/hooks.json` (default `~/.codex`), and trust for those hooks. |
| Devin | `devin` is on the daemon's `PATH` | Hook entries in `$XDG_CONFIG_HOME/devin/config.json` (default `~/.config/devin/config.json`). |
| Antigravity | `agy` is on the daemon's `PATH` | A hook named `dot-agent-deck` in `~/.gemini/config/hooks.json`, which the Antigravity app and IDE read too. It does nothing in an `agy` started outside the deck. See [Antigravity CLI](#antigravity-cli). |
| Pi | Every time the deck starts a Pi pane | A bundled extension; nothing to install. |

The deck changes only its own entries; your hooks and their order are left alone.

## When the deck installs or repairs them

- **When the TUI or the daemon starts**, for each agent it detects. The desktop app does the same when it starts its daemon.
- **Before it starts an agent**, from either client or a scheduled task. OpenCode's plugin is installed or repaired every time; if it cannot be written, the agent's card says so. For Claude Code, Codex, Devin and Antigravity, hooks are installed when they call no copy of the deck or a deleted one, so an agent you set up after the deck started gets its hooks without a restart. A hook a newer agent version supports is added at the next deck start or by `dot-agent-deck hooks refresh`.

The deck recognises the agent by the agent type a role declares, or else by the command's name, so a launcher such as `devbox run claude` with no declared type is not checked before it starts ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)).

When the TUI starts and installs or repairs hooks, its status line says so, for example `Installed or repaired the deck's hooks for Claude Code and Codex.` When it cannot update an agent's hooks, for example because `~/.claude/settings.json` is not valid JSON, it leaves the file as it was and says `<agent>'s hooks could not be updated: <reason>.`, again when you quit. Fix what the reason names, then start the TUI again or run `dot-agent-deck hooks refresh`. The desktop app shows none of these notes: run `dot-agent-deck hooks refresh` to check.

Some Claude Code hooks need a newer Claude Code, so the deck runs `claude --version` before it writes them. When that gives no answer in time, the deck leaves the hooks you already have as they were, adds no new ones, and says `Claude Code's version could not be checked`, naming the hooks: in the TUI's status line and again when you quit (when it kept any), and in the output of `hooks install` and `hooks refresh`. Your agents keep working and messages still reach them. Run `dot-agent-deck hooks refresh` once `claude --version` answers in a terminal. If you moved to an older Claude Code, do this too, since the deck removes hooks that version may not accept only once it knows the version.

An agent already running when its hooks were installed may need a restart. If a card stays on its first status while the agent works, see [Troubleshooting → Hooks](troubleshooting-agents.md#hooks).

## Which copy of the deck the hooks run

The hooks call the installed binary by its absolute path, so moving or deleting it breaks them until you install them again.

**The copy must be one only you and root can change**: the file, every directory above it and any symlink on the way must belong to you or root, with no other account able to write to them (a group holding only you, macOS's `admin` group, and sticky directories such as `/tmp` are fine). A copy that fails is skipped; when none passes, `dot-agent-deck hooks install` fails naming the file or directory, for example that `/srv/tools` is writable by every account. Run `chmod go-w` on what it names, or install the deck in `~/.local/bin`, then install the hooks again. On native Windows the copy must be one only you and administrators can change ([Windows → Who else can reach your deck](windows.md#who-else-can-reach-your-deck)).

**With more than one copy installed** (for example Homebrew's and one in `~/.local/bin`):

- Starting an installed copy of a **newer** release moves the hooks to it; starting an older or same-release copy leaves them where they are.
- The hooks move to another installed copy when the one they call is deleted.
- `dot-agent-deck hooks install` moves them to the copy you run it from, even an older one.
- The desktop app's bundled copy does not take the hooks over from a CLI you installed; when that CLI is older than the app, both clients tell you ([When hooks run an older copy](#when-hooks-run-an-older-copy)).

After the hooks move to a newer copy, Codex may ask you once to review the changed hooks.

## Install, refresh or remove them by hand

For example after installing an agent for the first time or after moving the binary:

```bash
dot-agent-deck hooks install                    # Claude Code (the default)
dot-agent-deck hooks install --agent opencode
dot-agent-deck hooks install --agent codex
dot-agent-deck hooks install --agent devin
dot-agent-deck hooks install --agent antigravity
dot-agent-deck hooks uninstall --agent <agent>  # remove them
```

Pi has no hooks to install. `hooks install` writes the configuration even when the agent's directory does not exist yet. On success it prints what it installed (for Codex, `Trusted hooks: <n>`, and a note naming any deck hook you turned off in Codex's `/hooks` list); on failure it prints `Failed to install <agent> hooks: <reason>` and exits non-zero.

`dot-agent-deck hooks refresh` does what starting the deck does, for every installed agent, and reports what each agent's hooks call, for example `Claude Code and Codex hooks now run this copy (v0.48.0). Restart agents that were already running so they use them.` Hooks that call another copy of the same or a newer release are left alone. It exits non-zero, printing the `hooks install --agent <agent>` command to run, when it left an agent's hooks on an older copy or could not update them. `--json` prints the report as JSON.

An upgrade of the CLI from the desktop app, the TUI or `dot-agent-deck upgrade` runs `hooks refresh` for you ([Your agents' hooks after an upgrade](upgrading.md#your-agents-hooks-after-an-upgrade)).

## When hooks run an older copy

If an agent's hooks call a `dot-agent-deck` older than the deck you are running, for example after you upgrade the desktop app but not the Homebrew copy the hooks call, the deck names the agents, the copy, both versions and the fix:

- **Desktop app:** a strip under that daemon's header, on the Dashboard and the daemon's screen, with a **Copy** button for the command.
- **TUI:** a line at the bottom of the dashboard, such as `⚠ Claude Code, Codex hooks run dot-agent-deck 0.45.1 (/opt/homebrew/bin/dot-agent-deck); this deck is 0.46.0 — Run: brew upgrade dot-agent-deck`. A narrow terminal shortens it and can drop the fix; widen it or use the desktop app.

The fix is `Run: brew upgrade dot-agent-deck` (a Homebrew copy), `Run: <path> hooks install --agent <agent>` (PowerShell form on Windows), or, when no command can be offered, upgrade the copy the notice names or run `hooks install` from the copy you want. The notice goes within about a minute of the hooks no longer calling the old copy.

**The desktop app run from its disk image (macOS).** Opened straight from the disk image or from Downloads, with no other `dot-agent-deck` in `~/.local/bin` or on your `PATH`, the app installs no hooks, and both clients say `Agent hooks are off` with `Move DOT Deck (Agent Deck.app) to /Applications and reopen it to turn agent hooks on.`

Pi is not named in this notice: its extension runs the copy that started its pane, or the one `DOT_AGENT_DECK_BIN` names ([A card says the deck integration is out of date](troubleshooting-agents.md#a-card-says-the-deck-integration-is-out-of-date-too-old-or-not-connected)).

## OpenCode 1.x and 2.x

The deck works with OpenCode 1.18.29 and later 1.x releases, and with OpenCode 2, in both clients. You do not tell the deck which version you run: its plugin loads in both, so upgrading, downgrading or running both on one machine needs nothing from you; restart OpenCode agents that were running when you upgraded.

**OpenCode older than 1.18.29 is not supported.** The card says, for example, `Upgrade OpenCode to 1.18.29 or later, then restart: version 1.18.28 is too old for the deck`.

**OpenCode 2 needs its own server in each pane** (`--standalone`), or the deck cannot tell one pane's agent from another.

- When the agent's command runs `opencode` directly (`opencode`, `opencode mini`, `/usr/local/bin/opencode`, …), the deck adds `--standalone` as it starts the agent; your configured command is unchanged, and one that already says `--standalone` or `--server` is left alone.
- When a wrapper starts it (a script, an alias, `devbox run oc`), add `--standalone` inside the wrapper or run `opencode service set disabled true` once, and declare `agent = "opencode"` on the role ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)).

An agent on the shared service shows `Add --standalone to the command or run opencode service set disabled true, then restart: OpenCode 2's shared service hides this agent`. [An OpenCode card says to add --standalone, to install the plugin, or to upgrade](troubleshooting-agents.md#an-opencode-card-says-to-add---standalone-to-install-the-plugin-or-to-upgrade) lists each OpenCode card message.

**Choosing the model on OpenCode 2.** Its full interface refuses `--model`; set the model in OpenCode's configuration, or start `opencode mini --model <provider/model>`.

**Questions and forms.** An OpenCode 2 form shows **Needs Input** in both clients. Answer in OpenCode's pane any form in `opencode mini` (its card shows `answer this form in OpenCode: <the form's title>`) and any form with conditional, hidden or prefilled fields.

**Deck messages in `opencode mini`.** A message leaves what you were typing in place. When another OpenCode session starts in the same directory while a `mini` is starting, the deck delivers to neither and shows the messages as not delivered: start `mini` agents a few seconds apart, give each its own directory, or start each with `--session <id>`. `mini` hides the commands an agent runs by default, so a delegated task's work can look short in the pane.

**Going back from OpenCode 2 to 1.x.** OpenCode 1.x stops with `Database is not empty and has no session table`; that is OpenCode's behaviour, so read its documentation before you downgrade.

## Antigravity CLI

The deck works with Google's [Antigravity CLI](https://antigravity.google/docs/getting-started?tab=cli) (`agy`) on macOS and Linux (not tried yet on [native Windows](windows.md#which-agents-work-on-native-windows)), with a card, the statuses in [Session Statuses](session-management.md#which-agents-report-which-status), deck messages and delegated tasks in both clients. Gemini CLI is not supported.

**Install it and sign in once yourself:**

1. Install it with `curl -fsSL https://antigravity.google/cli/install.sh | bash`, which puts `agy` in `~/.local/bin`. It must be on the `PATH` of the account the daemon runs as.
2. Run `agy` in a terminal outside the deck and complete its first-run screens and sign-in (Google account, API key or Gemini Enterprise).
3. Start the deck, which installs the hook when `agy` is on its `PATH`; `dot-agent-deck hooks install --agent antigravity` installs it right away.

The first time the deck starts `agy` in a folder you have not trusted, its card shows **Needs Input** with `Trust this folder?`; answer it in the pane.

**What is different from the other agents:**

- **Start `agy` as the pane's command** (`agy`, `agy --model <model>`, or a role with `agent = "agy"`) to have its card show **Needs Input** and interrupted turns from the start. An `agy` started from a shell inside a pane is read from its first prompt on; after it quits, start a fresh pane for the next agent.
- **Its session starts with your first prompt.** Until then the card shows **Idle** once `agy`'s input box is up.
- **Its reason is on the card**, for example `Approve Bash: rm -f probe.txt` or `Sign in required`: on the desktop app's tile, under `Dir:` in the TUI.
- **Turning the hook off.** `agy`'s `/hooks` lists it as `dot-agent-deck`; turning it off there stops the card's prompt and tool detail and message hand-over, and the deck leaves it off. Turn it on again in `/hooks`.

**Antigravity support is experimental, and a dialog says so.** The first time you start Antigravity from the new-agent form, and about once every 100 such starts after that, a dialog titled **Antigravity support is experimental** asks you to tell the project how it works. Until you close it, what you type goes to the dialog, but it takes no key or click until you pause for a moment, so typing or a double click already under way when it opens cannot answer it. **Open issues** (`o`) opens a new issue in your browser, **Later** (`l` or `Esc`) closes it until next time, and **Don't show again** (`d`) closes it for good in both clients. Agents started by an orchestration, a dispatch or a restore do not count.

**Google's terms for automating `agy`.** Google's [Antigravity FAQ](https://antigravity.google/docs/faq#can-i-use-antigravity-cli-headless-mode-in-third-party-coding-agents-or-automate-account-switching) says that "wrapping `agy` inside third-party coding agents or applications, or automating account rotation, is not supported under consumer plans", and [recommends](https://antigravity.google/docs/faq#why-cant-i-use-third-party-software-such-as-claude-code-openclaw-or-opencode-with-my-antigravity-login) a Gemini Enterprise or Google AI Studio API key. The deck runs the `agy` you installed, signed in as you chose; read Google's terms and decide which sign-in to use.
