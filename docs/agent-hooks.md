# Agent Hooks

DOT Deck (`dot-agent-deck`) learns each agent's status (Thinking, Working, Needs Input, and so on) from hooks or plugins it installs into that agent's own configuration. It installs them by itself when the TUI or the daemon starts and before it starts an agent, so usually there is nothing to do; `dot-agent-deck hooks install --agent <agent>` installs them by hand and `dot-agent-deck hooks refresh` checks them all. The desktop app and the TUI use the same hooks.

## What is installed for each agent

Whenever the TUI or the daemon starts, it installs the hooks for each agent it detects:

| Agent | Installed when | What is written |
|---|---|---|
| Claude Code | `~/.claude` exists | Hook entries in `~/.claude/settings.json`. The `StopFailure` hook (used for **Error** and **Blocked**) and the `PostToolUseFailure` hook (which tells the deck that a tool call that failed has ended) only when `claude --version` reports 2.1.78 or newer. |
| OpenCode | `$XDG_CONFIG_HOME/opencode` (default `~/.config/opencode`, also when `XDG_CONFIG_HOME` is empty or not an absolute path), `~/.opencode` or `$OPENCODE_CONFIG_DIR` exists; and every time the deck starts an OpenCode agent, even on a machine where OpenCode has never run | The plugin file `plugin/dot-agent-deck.js` in `$XDG_CONFIG_HOME/opencode`, which the deck creates if it is missing, and in `$OPENCODE_CONFIG_DIR` when that exists; `dot-agent-deck-tui.js` and `plugins/dot-agent-deck-tui/` for OpenCode's interface. See [OpenCode 1.x and 2.x](#opencode-1x-and-2x). |
| Codex | `codex` is on the daemon's `PATH` | Hooks in `$CODEX_HOME/hooks.json` (default `~/.codex`), and trust for those hooks. |
| Devin | `devin` is on the daemon's `PATH` | Hook entries in `$XDG_CONFIG_HOME/devin/config.json` (default `~/.config/devin/config.json`). |
| Antigravity | `agy` is on the daemon's `PATH` | A hook named `dot-agent-deck` in `~/.gemini/config/hooks.json`, a file the Antigravity app and IDE read too. The hook does nothing in an `agy` started outside the deck. See [Antigravity CLI](#antigravity-cli). |
| Pi | Every time the deck starts a Pi pane | A bundled extension; nothing to install. |

The deck changes only the entries it recognises as its own: your own hooks, and their order, are left alone. When the hooks are already current, starting the deck leaves the agent's configuration file untouched.

## When the deck installs or repairs them

- **When the TUI or the daemon starts**, for each agent it detects. The desktop app runs the same install when it starts its daemon.
- **Before it starts an agent**, from the desktop app, the TUI or a scheduled task. For OpenCode the deck installs or repairs the plugin every time; if it cannot write the plugin, the agent's card says so ([A card says the deck integration is out of date](troubleshooting-agents.md#a-card-says-the-deck-integration-is-out-of-date-too-old-or-not-connected)). For Claude Code, Codex, Devin and Antigravity it installs the hooks when they call no copy of the deck at all, or call one you have since deleted; hooks that already call an installed copy are left exactly as they are. So an agent you set up after the deck started gets its hooks when the deck next starts one of its agents, without restarting the deck. A hook a newer agent version supports is added when the deck next starts, or by `dot-agent-deck hooks refresh`.

The deck recognises the agent by the agent type a role declares, or else by the name of the command it runs, so an agent started through a launcher such as `devbox run claude` with no declared type is not checked before it starts ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)).

When the TUI starts and installs or repairs an agent's hooks, its status line says so for a few seconds, for example `Installed or repaired the deck's hooks for Claude Code and Codex.`; when they were already current it says nothing. When it cannot update an agent's hooks, for example because `~/.claude/settings.json` is not valid JSON, it leaves that file exactly as it was, and the status line says `<agent>'s hooks could not be updated: <reason>.` The same line is printed when you quit the TUI. Fix what the reason names, then start the TUI again or run `dot-agent-deck hooks refresh`. The desktop app does not show either note yet: run `dot-agent-deck hooks refresh` to check the hooks it left. When logging is on, the deck's log names each file a startup changed and the binary the hooks now call ([Logs and diagnostics](troubleshooting.md#logs-and-diagnostics)).

An agent that was already running when the hooks were installed may need a restart to load them. If a card stays on its first status while the agent works, see [Troubleshooting → Hooks](troubleshooting-agents.md#hooks).

## Which copy of the deck the hooks run

The hooks call the installed binary by its absolute path, so moving or deleting the binary breaks them until you install them again.

**The copy must be one only you and root can change**, because your agents run it as you at every hook. The copy, every directory above it, and any symlink on the way must belong to you or root, and no other account may be able to write to them. Group write is fine when the group holds only you (the private group Debian and Ubuntu give each account) and, on macOS, for the `admin` group Homebrew and `/Applications` use. A directory such as `/tmp`, where each account can change only its own files, is fine too. A copy that fails this is skipped for the next one the deck finds. When no copy passes, no hooks are installed, and `dot-agent-deck hooks install` fails with a reason that names the file or directory, for example that `/srv/tools` is writable by every account, and lists the copies it skipped. Run `chmod go-w` on what it names, or install the deck in `~/.local/bin`, then install the hooks again.

**With more than one copy installed** (for example Homebrew's and one in `~/.local/bin`):

- Starting an installed copy of a **newer** release moves the hooks to that copy.
- Starting an older copy, another copy of the same release, or a copy from a temporary directory, a mounted disk image or a build directory leaves them on the copy they call.
- The hooks also move to another installed copy when the one they call has been deleted.
- `dot-agent-deck hooks install`, run from a copy, moves them to that copy, even an older one; they then stay on it until a newer installed copy next starts.
- The desktop app's bundled copy does not take the hooks over from a CLI you installed; when that CLI is older than the app, both clients tell you ([When hooks run an older copy](#when-hooks-run-an-older-copy)).

After the hooks move to a newer copy, Codex may ask you once to review the changed hooks.

## Install, refresh or remove them by hand

To install or reinstall them, for example after installing an agent for the first time or after moving the binary:

```bash
dot-agent-deck hooks install                    # Claude Code (the default)
dot-agent-deck hooks install --agent opencode
dot-agent-deck hooks install --agent codex
dot-agent-deck hooks install --agent devin
dot-agent-deck hooks install --agent antigravity
```

`--agent` accepts `claude-code` (default), `opencode`, `codex`, `devin` and `antigravity`; Pi has no hooks to install. Unlike the automatic install, `hooks install` writes the configuration even when the agent's directory does not exist yet.

- **On success** it prints what it installed, for example `Installed hooks: SessionStart, SessionEnd, …` and `Settings file: /home/you/.claude/settings.json` for Claude Code; `Trusted hooks: <n>` for Codex, followed by a note naming any of the deck's hooks you have turned off in Codex's `/hooks` list ([Codex events not showing](troubleshooting-agents.md#codex-events-not-showing)); or `Installed hook `dot-agent-deck`: SessionStart, PreInvocation, PreToolUse, PostToolUse, Stop` and `Hooks file: …` for Antigravity.
- **On failure** it prints `Failed to install <agent> hooks: <reason>` and exits non-zero.
- `dot-agent-deck hooks uninstall --agent <agent>` removes them.

`dot-agent-deck hooks refresh` does what starting the deck does, for all the agents it finds installed, and says what each agent's hooks call:

- It updates each installed agent's hooks to the copy you run it from, leaving hooks that call another installed copy of the same or a newer release as they are, and reports, for example, `Claude Code and Codex hooks now run this copy (v0.48.0). Restart agents that were already running so they use them.`
- When it left an agent's hooks on another copy that is older, or whose version it could not read, it names that copy, prints the `hooks install --agent <agent>` command that moves them to the copy you ran, and exits non-zero.
- When it could not update an installed agent's hooks, for example because the settings file is not valid JSON (which it leaves as it was) or cannot be written, it says `<agent>'s hooks could not be updated: <reason>.`, prints that agent's `hooks install --agent <agent>` command, and exits non-zero. Fix what the reason names, then run the command.
- `--json` prints the same report as JSON.

An upgrade of the CLI from the desktop app, the TUI or `dot-agent-deck upgrade` runs `hooks refresh` for you ([Your agents' hooks after an upgrade](upgrading.md#your-agents-hooks-after-an-upgrade)).

## When hooks run an older copy

If an agent's hooks call a `dot-agent-deck` older than the deck you are running, for example after you upgrade the desktop app but not the Homebrew copy the hooks call, the deck tells you which agents, which copy, both versions and what to do:

- **Desktop app:** a strip under that daemon's header, on the Dashboard and on the daemon's own screen, with the same words, the whole command when the fix is one, and a **Copy** button that copies it. Only the affected daemon shows it, and it does not block anything.
- **TUI:** a line at the bottom of the dashboard, such as `⚠ Claude Code, Codex hooks run dot-agent-deck 0.45.1 (/opt/homebrew/bin/dot-agent-deck); this deck is 0.46.0 — Run: brew upgrade dot-agent-deck`. In a narrow terminal the line is shortened, keeping the first agent and both versions; a fix that does not fit is left out, and a wider terminal or the desktop app shows it. With more than one notice, the line shows the first and how many more there are.

The fix is one of:

- `Run: brew upgrade dot-agent-deck`: the hooks call a Homebrew copy. Upgrade it.
- `Run: <path> hooks install --agent <agent>`: the deck you are running can take the hooks over. Run the command it shows. On Windows it is written for PowerShell, as `& '<path>' hooks install --agent <agent>`, with `;` between the commands for several agents.
- ``Upgrade the dot-agent-deck the hooks run, or run `hooks install` from the copy you want the hooks to use.``: the deck cannot offer a command for that copy. Upgrade or replace the copy the notice names, or run `hooks install` from the copy you want the hooks to call.

A copy too old to report its version is named as one that "predates version reporting", and a copy that did not answer as one that "did not report its version"; the fix is the same. When an agent's hooks call more than one copy, each older copy has its own notice. Once the hooks no longer call the old copy, because you ran `hooks install` from the copy you want or upgraded the old one, the notice goes away within about a minute, without a restart.

**The desktop app run from its disk image (macOS).** If you open the desktop app straight from its disk image, or before moving it out of Downloads (macOS then runs it from a temporary location), and no other copy of `dot-agent-deck` is installed in `~/.local/bin` or on your `PATH`, it installs no hooks, and both clients say `Agent hooks are off` with `Move DOT Deck (Agent Deck.app) to /Applications and reopen it to turn agent hooks on.` Do that, and the hooks are installed when the app starts again.

Pi is not named in this notice. Its extension runs the copy that started its pane, unless you point it at another copy with `DOT_AGENT_DECK_BIN` ([A card says the deck integration is out of date](troubleshooting-agents.md#a-card-says-the-deck-integration-is-out-of-date-too-old-or-not-connected)).

## OpenCode 1.x and 2.x

The deck works with OpenCode 1.18.29 and later 1.x releases, and with OpenCode 2. An OpenCode 2 agent gets the same card, deck messages and delegated tasks as an OpenCode 1.x agent, in the desktop app and the TUI, except for the differences in this section.

**You do not tell the deck which version you run.** The deck sets its plugin up so that OpenCode 1.x and OpenCode 2 both load it: in `$XDG_CONFIG_HOME/opencode` (default `~/.config/opencode`), and in `$OPENCODE_CONFIG_DIR` when you set it, removing the deck's own older copy from `~/.opencode`, which OpenCode 2 would otherwise refuse as a duplicate plugin. So upgrading OpenCode from 1.x to 2, going back, or running both on one machine needs nothing from you; restart OpenCode agents that were already running when you upgraded. Before it starts an OpenCode agent, the deck asks the OpenCode that the agent's command runs for its version, to start OpenCode 2 the way it needs and to tell you about a version it does not support.

**OpenCode older than 1.18.29 is not supported.** When the deck knows the version the agent runs, the agent's card says so, for example `Upgrade OpenCode to 1.18.29 or later, then restart: version 1.18.28 is too old for the deck`. [Troubleshooting](troubleshooting-agents.md#an-opencode-card-says-to-add---standalone-to-install-the-plugin-or-to-upgrade) says when the deck knows it for an agent started through a wrapper.

**OpenCode 2 has to run with its own server in each pane.** By default OpenCode 2 connects each `opencode` you start to one shared background service, and in that service the deck cannot tell one pane's agent from another's. Its `--standalone` flag gives each OpenCode its own server instead.

- When the agent's command runs `opencode` directly, for example `opencode`, `opencode mini`, `opencode --continue`, `/usr/local/bin/opencode` or `./opencode` (found from the agent's working directory), the deck adds `--standalone` for you when it finds OpenCode 2. It adds the flag only as it starts the agent: the command you configured stays as you wrote it. A command that already says `--standalone` or `--server` is left alone.
- When the command starts OpenCode through a wrapper, such as a script, an alias or `devbox run oc`, the deck cannot add the flag. Add `--standalone` to the `opencode` command inside the wrapper, or run `opencode service set disabled true` once, which makes OpenCode 2 on the machine run with its own server. Also declare the agent, `agent = "opencode"`, on the role ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)), so the deck knows the pane runs OpenCode and can warn you on its card when something is wrong.

If an OpenCode 2 agent runs on the shared service anyway, its card says `Add --standalone to the command or run opencode service set disabled true, then restart: OpenCode 2's shared service hides this agent` when the deck knows the agent runs OpenCode 2; when it does not, the card's not-reporting notice names `--standalone` as the first fix. [An OpenCode card says to add --standalone, to install the plugin, or to upgrade](troubleshooting-agents.md#an-opencode-card-says-to-add---standalone-to-install-the-plugin-or-to-upgrade) lists each OpenCode card message and what to do.

**Choosing the model on OpenCode 2.** OpenCode 2's full interface (`opencode`) refuses the `--model` flag, so a command such as `opencode --model gpt-6-luna` written for OpenCode 1.x does not start on OpenCode 2. Set the model in OpenCode's configuration instead, or start `opencode mini --model <provider/model>`.

**Questions and forms.** When OpenCode 2 asks you something with a form, its card shows **Needs Input** in both clients. In OpenCode's full interface (`opencode`), the deck knows the form's questions and options, so in the desktop app you can [answer it by voice](desktop/voice-typing.md#answering-an-agents-question), as you can on OpenCode 1.x; in the TUI, which has no voice control, you answer it in the pane. These forms are answered in OpenCode's pane in both clients:

- each form in `opencode mini`: the card shows `answer this form in OpenCode: <the form's title>`;
- a form with a question that appears only after another one is answered, a hidden field, or a field OpenCode fills in from elsewhere.

**Deck messages in `opencode mini`.** A deck message or delegated task reaches OpenCode 2's `mini` and leaves what you were typing in place. An `opencode mini` agent may not receive deck messages when another OpenCode session starts in the same directory while that mini is starting, for example a second `opencode mini` started at the same moment, or your own `opencode` or `opencode run` there: the deck then delivers to neither and shows those messages as not delivered. Start `opencode mini` agents a few seconds apart from each other and from other OpenCode sessions in that directory, give each its own directory, or start each with `--session <id>`. By default, OpenCode 2's `mini` does not show the commands the agent runs or their output, so a delegated task's work can look shorter in the pane than it was; that is OpenCode's own display setting, not the deck's.

**A message that arrives on OpenCode 2's home screen.** When a deck message opens a new session from OpenCode 2's home screen while you have unsent text there, the text moves into the new session's prompt, so you do not lose it.

**Going back from OpenCode 2 to 1.x.** OpenCode 1.x cannot open the data OpenCode 2 has used, and stops with `Database is not empty and has no session table`. This is OpenCode's behaviour, with or without the deck; see OpenCode's documentation before you downgrade.

## Antigravity CLI

The deck works with Google's [Antigravity CLI](https://antigravity.google/docs/getting-started?tab=cli) (`agy`), its successor to Gemini CLI, on macOS and Linux. An Antigravity agent gets a card with its own badge, the statuses in [Session Statuses](session-management.md#which-agents-report-which-status), deck messages and delegated tasks, in the desktop app and the TUI alike. Gemini CLI itself is not supported.

**Install it and sign in once yourself.** The deck starts `agy` but neither installs it nor signs in for you.

1. Install it with Google's installer, `curl -fsSL https://antigravity.google/cli/install.sh | bash`, which puts `agy` in `~/.local/bin`. It must be on the `PATH` of the account the deck's daemon runs as.
2. Run `agy` yourself in a terminal, outside the deck, and complete its first-run screens: the colour scheme and display choices, Google's terms, and the sign-in with your Google account, an API key or Gemini Enterprise, as [Google's guide](https://antigravity.google/docs/getting-started?tab=cli) describes.
3. Start the deck. The daemon installs the hook by itself at start when `agy` is on its `PATH`, and, if it was already running, before it next starts an Antigravity agent; `dot-agent-deck hooks install --agent antigravity` installs it right away.

`agy` asks once per folder whether you trust it. The first time the deck starts `agy` in a folder you have not trusted, its card shows **Needs Input** with `Trust this folder?`; answer it in the agent's pane.

**What is different from the other agents:**

- **`agy` as the agent's command, or started from a shell.** In a pane whose command is `agy` (such as `agy`, `agy --model <model>` or `/path/to/agy`), or whose role declares `agent = "agy"` ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)), the card shows **Needs Input** and an interrupted turn from the start. An `agy` you start from a shell inside a pane is read from its first prompt on; before that its card shows neither its input box nor a start-up question such as `Trust this folder?`. After you quit an `agy` started from a shell, start a fresh pane for the next agent, so its card shows only what runs now.
- **Its first hook runs with your first prompt.** `agy` starts its session when you send it its first prompt, not when it opens. Until then, in a pane whose command is `agy`, the card shows **Idle** once `agy`'s input box is up, with no prompt or tool on it.
- **Its reason is on the card.** When `agy` waits for a permission or a sign-in, or a turn ends in an error, the card shows `agy`'s own words for it, for example `Approve Bash: rm -f probe.txt` or `Sign in required`: in the desktop app on the agent's tile, in the TUI under `Dir:`.
- **Turning the hook off.** `agy`'s `/hooks` command lists the deck's hook as `dot-agent-deck`. Turning it off there turns off the card's prompt and tool detail and the deck's message hand-over, and the deck leaves it off when it reinstalls the hook. Turn it on again in `/hooks`.

**Antigravity support is experimental, and a dialog says so.** The first time you start Antigravity from the new-agent form (**New agent** in the desktop app, `Ctrl+n` in the TUI), a dialog titled **Antigravity support is experimental** opens over the new agent, asking you to tell the project how it works for you, and showing the address of the project's issues. After that it comes back about once every 100 Antigravity starts, counting starts in both clients. Until you close it, what you type goes to the dialog, not to the agent. Its choices:

- **Open issues** (`o`) opens the page for a new issue in your browser, or shows the address when no browser opens. The dialog comes back at the next interval.
- **Later** (`l` or `Esc`) closes it until the next interval.
- **Don't show again** (`d`) closes it for good, in both the desktop app and the TUI.

In the desktop app you can also choose by voice ([Voice control](desktop/voice.md)). Agents an orchestration or a dispatch starts, agents a restored session brings back, and an `agy` you type into a shell do not count as starts and do not show the dialog. If the deck cannot save the dialog's state file ([Where configuration lives](configuration.md#where-configuration-lives)), it says so once, and your choice holds until you quit the client.

**Google's terms for automating `agy`.** Google's [Antigravity FAQ](https://antigravity.google/docs/faq#can-i-use-antigravity-cli-headless-mode-in-third-party-coding-agents-or-automate-account-switching) says that "wrapping `agy` inside third-party coding agents or applications, or automating account rotation, is not supported under consumer plans", and, for using [third-party software with an Antigravity login](https://antigravity.google/docs/faq#why-cant-i-use-third-party-software-such-as-claude-code-openclaw-or-opencode-with-my-antigravity-login), recommends a Gemini Enterprise or Google AI Studio API key. The deck runs the `agy` you installed, signed in as you chose. Read Google's FAQ and terms and decide which sign-in to use.
