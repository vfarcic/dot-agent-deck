# Troubleshooting agents, hooks and status

When an agent will not start in a DOT Deck (`dot-agent-deck`) pane, or its card shows no status, prompt or tool detail, the cause is usually the agent's command or its hooks. The usual fix is `dot-agent-deck hooks install --agent <agent>` followed by restarting the agent; each entry below starts from the message or card you see, in the TUI and the desktop app alike.

Logs, the daemon, upgrades and panes are in [Troubleshooting](troubleshooting.md); deck messages and the doorbell are in [Troubleshooting agent input and messages](troubleshooting-messages.md).

## Spawning agents

### A bare command like `claude`, `opencode`, `pi`, `codex`, `devin` or `agy` fails to spawn

A pane comes up with an error such as:

```text
Unable to spawn claude because it doesn't exist on the filesystem and was not found in PATH
```

The daemon looks up a bare command on its own `PATH`. When it starts, it runs your login shell (`$SHELL -ilc`) once and adopts the `PATH` that shell reports, so commands installed under `~/.local/bin` or added by `~/.bashrc` normally resolve. The lookup fails when the command is not on your login shell's `PATH`, when you installed the agent or changed your `PATH` after the daemon started, or when the shell took longer than 10 seconds and the daemon kept the `PATH` it inherited.

1. Check that the command resolves in a fresh login shell:

   ```bash
   $SHELL -ilc 'command -v claude'
   ```

   If that prints nothing, add the install directory to `PATH` in your shell startup files (for example `~/.profile` or `~/.bashrc`) until it does.
2. Restart the daemon so it reads the `PATH` again ([Recycling the daemon](troubleshooting.md#recycling-the-daemon)), then start the agent again.

Alternatively, give the full path to the agent as the command. If `command -v` finds it, the daemon was restarted, and the pane still cannot spawn it, look for the `login-shell PATH` line in the daemon's log ([Enabling Debug Logs](troubleshooting.md#enabling-debug-logs)): it records the `PATH` the daemon adopted, or that it captured none.

## Hooks

Hooks are how an agent tells the deck what it is doing: prompts, tool use, waiting for you, finishing. Without them a card still appears, but its status is coarse and it shows no tool or prompt detail. The deck installs them for you: when the TUI starts and when the daemon starts (which covers the desktop app), it installs hooks for every supported agent it detects.

| Agent | Detected when | What the deck writes |
| --- | --- | --- |
| Claude Code | `~/.claude/` exists | hook entries in `~/.claude/settings.json` for `SessionStart`, `SessionEnd`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `Notification`, `Stop`, `PreCompact`, `SubagentStart` and `SubagentStop`, plus `StopFailure` and `PostToolUseFailure` when the installed Claude Code is 2.1.78 or newer, and `PermissionRequest` when it is 2.1.136 or newer |
| OpenCode | `$XDG_CONFIG_HOME/opencode/` (default `~/.config/opencode/`), `~/.opencode/` or `$OPENCODE_CONFIG_DIR` exists | the plugin `plugin/dot-agent-deck.js` in `$XDG_CONFIG_HOME/opencode/` (created if missing) and in `$OPENCODE_CONFIG_DIR` when that exists; `dot-agent-deck-tui.js` in `$XDG_CONFIG_HOME/opencode/` for OpenCode 1.x's interface; `plugins/dot-agent-deck-tui/` in OpenCode 2's configuration directory (`$OPENCODE_CONFIG_DIR`, else `$XDG_CONFIG_HOME/opencode/`) ([OpenCode 1.x and 2.x](installation.md#opencode-1x-and-2x)) |
| Codex | `codex` is on the `PATH` | `hooks.json` in the Codex home (`$CODEX_HOME`, else `~/.codex`), and trust records for exactly those hooks in that home's `config.toml` |
| Devin | `devin` is on the `PATH` | a `"hooks"` object in `$XDG_CONFIG_HOME/devin/config.json` (when `XDG_CONFIG_HOME` is an absolute path), else `~/.config/devin/config.json` |
| Antigravity | `agy` is on the `PATH` | one hook named `dot-agent-deck` in `~/.gemini/config/hooks.json`, for `SessionStart`, `PreInvocation`, `PreToolUse`, `PostToolUse` and `Stop`; your other hooks there, and whether you turned the deck's off in `agy`'s `/hooks`, are kept ([Antigravity CLI](installation.md#antigravity-cli)) |
| Pi | `pi` is on the `PATH` | no hooks; the daemon writes the deck's Pi extension to `$PI_CODING_AGENT_DIR/extensions/dot-agent-deck` (default `~/.pi/agent/extensions/dot-agent-deck`) when it starts, and again, into the directory that agent's own `HOME` and `PI_CODING_AGENT_DIR` name, each time it starts an agent it identifies as Pi. `dot-agent-deck orchestrator setup` does the same on demand |

Each hook runs `<path to dot-agent-deck> hook --agent <agent>`. On macOS and Linux, an agent started with `DOT_AGENT_DECK_BIN` set to an absolute path reports through the binary that variable names, and other agents run the installed binary (see [Environment variables](configuration.md#paths-and-endpoints)); a value that is not an absolute path is ignored. The OpenCode plugin and the Pi extension honour the same variable. On Windows, Claude Code and Codex hooks always run the installed binary, and because `$HOME` is usually unset there, Codex hooks are installed only when `CODEX_HOME` is set.

What else to know about the install:

- **Your own settings are kept.** The deck changes only entries it recognises as its own, including where your hook shares a rule with a deck entry. For Claude Code, an install also removes the deck's entries from hook types it no longer installs, such as `StopFailure` and `PostToolUseFailure` after Claude Code is downgraded below 2.1.78. Hooks an earlier release wrote are refreshed the next time the deck installs hooks.
- **The startup install is silent.** A problem is written to the log ([Enabling Debug Logs](troubleshooting.md#enabling-debug-logs)) and does not stop the deck. Run the install by hand ([Manual Management](#manual-management)) to see errors on your terminal.
- **It runs when the daemon starts.** After you install an agent, or upgrade the desktop app from a version that did not install hooks, a daemon already running has not installed them: restart it ([Recycling the daemon](troubleshooting.md#recycling-the-daemon)) or run [the manual install](#manual-management).
- **A path with a backslash gets no hooks.** On macOS and Linux, a `dot-agent-deck` installed at a path that contains `\` gets no Claude Code, Codex, Devin or Antigravity hooks: the install fails with an error naming the path and leaves the agent's configuration as it was. Install `dot-agent-deck` at a path without one, then reinstall the hooks. The OpenCode plugin and the Pi extension install as usual there. An unsafe hook entry another copy left behind is fixed by the next install.

### Checking that hooks are installed

Each command prints the binary every deck hook names, followed by its `hook --agent` arguments (a `DOT_AGENT_DECK_BIN` wrapper in front of it is left out). Each line should name an installed `dot-agent-deck` binary (for example `~/.local/bin/dot-agent-deck` or the one `command -v dot-agent-deck` prints), not a `target/debug` or `target/release` directory and not a file that no longer exists:

```bash
# Claude Code
grep -oE "('[^']*'|[^\"' ]+) hook --agent claude-code" ~/.claude/settings.json | sort -u

# Codex
grep -oE "('[^']*'|[^\"' ]+) hook --agent codex" "${CODEX_HOME:-$HOME/.codex}/hooks.json" | sort -u

# Devin
grep -oE "('[^']*'|[^\"' ]+) hook --agent devin" "${XDG_CONFIG_HOME:-$HOME/.config}/devin/config.json" | sort -u

# Antigravity
grep -oE "('[^']*'|[^\"' ]+) hook --agent antigravity" ~/.gemini/config/hooks.json | sort -u

# OpenCode (prints the pinned binary from each plugin file that exists)
grep -h 'const BINARY_PATH' "${XDG_CONFIG_HOME:-$HOME/.config}/opencode/plugin/dot-agent-deck.js" ~/.opencode/plugin/dot-agent-deck.js ${OPENCODE_CONFIG_DIR:+"$OPENCODE_CONFIG_DIR/plugin/dot-agent-deck.js"} 2>/dev/null
```

No output means no deck hooks are installed for that agent. Then start an agent in the deck and check that its card moves past a coarse status and shows its prompt and tools.

### A newly installed agent never changes status

The agent works, but its card stays on a coarse status with no prompt or tool detail. The automatic install writes hooks only for an agent it detects ([Hooks](#hooks) has the table): Claude Code and OpenCode by their config directory, Codex, Devin and Antigravity by their command (`agy` for Antigravity) on the daemon's `PATH`. It runs when the deck starts, and again each time the deck starts an agent whose hooks are missing or call a deleted copy of the deck, so an agent set up after the daemon started usually gets its hooks when the deck next starts it ([Agent hooks](installation.md#agent-hooks)). An agent can still be left without them: Claude Code's very first run, before `~/.claude` exists; Codex, Devin or Antigravity when its command is not on the daemon's `PATH`; an agent started through a launcher the deck does not recognise; or a settings file the deck could not write.

1. Install them explicitly: `dot-agent-deck hooks install --agent <claude-code|opencode|codex|devin|antigravity>`.
2. Restart the agent (close its pane and start it again), because an agent reads its hook configuration when it starts.
3. Check with [Checking that hooks are installed](#checking-that-hooks-are-installed).

### An Antigravity card shows a sign-in, never shows Needs Input, or shows no detail

*Applies to the TUI and the desktop app.*

- **The card shows Needs Input with `Sign in required` or `Finish setup`.** `agy` is not signed in, or its first-run screens are not done, for the account the daemon runs as. The deck does not sign in for you: run `agy` yourself in a terminal outside the deck, complete its screens and sign in, then restart the agent from the deck ([Antigravity CLI](installation.md#antigravity-cli)).
- **The card never shows Needs Input, or stays Working after you interrupt a turn.** For an `agy` started from a shell inside a pane, the deck reads `agy`'s status from its first prompt on, so send it one first. To have it read from the start, run `agy` as the pane's command, or add `agent = "agy"` to a role whose command runs a launcher ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)). `agy` reports its status only while `AGY_CLI_OSC7501=on` is in its environment, which the deck sets in every pane: a launcher, script or shell setup that clears or changes it turns the report off.
- **The card shows Idle but never a prompt or a tool.** `agy` runs the deck's hook only once you send it its first prompt, so send one first. If the card still shows no prompt, the hook is not running: `agy` was not on the daemon's `PATH` when the daemon started, or you turned the `dot-agent-deck` hook off in `agy`'s `/hooks` list, which the deck leaves as you set it. Run `dot-agent-deck hooks install --agent antigravity`, turn the hook on in `/hooks` if it is off, and restart the agent from the deck.

### A hook fails with `not found` and names a path you never typed

An agent reports something like:

```text
Stop hook error: /bin/sh: 1: /home/you/code/dot-agent-deck-pr-356/target/release/dot-agent-deck: not found
```

The hook command in that agent's config names a deck binary that is no longer there. A build directory is the usual cause: `cargo clean` removes it, and deleting a git worktree removes it with the worktree.

The deck writes an **installed** binary into hooks when it can find one: `~/.local/bin/dot-agent-deck`, or a `dot-agent-deck` in a directory on your `PATH`. With no installed binary, it refuses to write a build-directory path (`hooks install` fails and says what to install), and pins any other path as a last resort, with a warning in the log. The desktop app on macOS opened from its disk image, or from the temporary location macOS runs an app from before it has been moved, gets no hooks, because that path stops working once the image is ejected or the app is reopened; both clients then say `Move DOT Deck (Agent Deck.app) to /Applications and reopen it to turn agent hooks on.`

To fix it:

1. **Start the deck once** (`dot-agent-deck`, or restart the daemon). On startup the deck rewrites a deck hook whose binary is missing so that it names the binary it resolves.
2. **Or reinstall explicitly**: `dot-agent-deck hooks install`, adding `--agent codex`, `--agent opencode`, `--agent devin` or `--agent antigravity` for the others.
3. **If the install refuses**, there is no installed deck to point at. Install one ([Installation](installation.md)) and run the install again.

Check with [Checking that hooks are installed](#checking-that-hooks-are-installed).

A hook whose binary still **exists** keeps calling it, even when it names a different copy from the one the deck would write, until an installed copy of a newer release starts and switches the hooks to itself. To switch now, run `dot-agent-deck hooks install` from the copy you want, or delete the copy you no longer want and start the deck once.

### The deck says an agent's hooks run an older dot-agent-deck

The TUI shows a line at the bottom of the dashboard, and the desktop app a strip under a daemon's header, such as:

```text
⚠ Claude Code, Codex hooks run dot-agent-deck 0.45.1 (/opt/homebrew/bin/dot-agent-deck); this deck is 0.46.0 — Run: brew upgrade dot-agent-deck
```

Those agents' hooks call an older copy of the deck than the one you are running, so a status, a reply or a signal that copy cannot send is missing; with a copy old enough, those cards stop updating altogether. It usually happens when two copies are installed and only one was upgraded, for example a Homebrew CLI next to the desktop app or next to a copy in `~/.local/bin`.

1. **Do what the notice says.**
   - `Run: brew upgrade dot-agent-deck` upgrades the Homebrew copy the hooks call.
   - `Run: <path> hooks install --agent <agent>` points the hooks at the deck you are running (on Windows it is a PowerShell command, `& '<path>' hooks install --agent <agent>`).
   - `Upgrade the dot-agent-deck the hooks run, …` means the deck you are running cannot take the hooks over: upgrade or replace the copy the notice names in parentheses, or run `hooks install` from the copy you want.
   - In the desktop app, **Copy** copies the command shown, and appears only when the fix is a command.
2. **Restart the agents** whose hooks changed, because an agent reads its hook configuration when it starts.
3. **Check** with [Checking that hooks are installed](#checking-that-hooks-are-installed): every line should name the copy you meant.

Once the hooks no longer call the old copy, the notice goes away within about a minute without restarting anything. Restarting the daemon does not clear it on its own while the copy it names is still older. Other things the notice can say:

- **A command as written instead of a path**, such as `dot-agent-deck`: the agent's hook settings call the deck by name alone. Run `hooks install` from the copy you want, which writes the full path.
- **"predates version reporting"** or **"did not report its version"**: the copy is too old to say its version, or did not answer in time. Treat both as an older copy.
- **A copy the agent's own settings do not name**, for example one a project's settings call: the notice goes away once that copy has sent nothing for about five minutes.
- **No fix in the TUI**: a command too wide for the terminal is replaced by the upgrade-or-reinstall advice, and a terminal too narrow for either shows the notice without a fix. Widen the terminal, or use the desktop app.

Pi is not named in this notice. Its extension runs the copy that started its pane, unless you point it at another copy with `DOT_AGENT_DECK_BIN`; for its own notice, see [A card says the deck integration is out of date, too old, or not connected](#a-card-says-the-deck-integration-is-out-of-date-too-old-or-not-connected).

### An agent's config file cannot be edited

`dot-agent-deck hooks install` or `hooks uninstall` fails with one of:

- `<path> is not valid JSON (left unchanged, original preserved at <path>.bak): …` — the config (for example `~/.claude/settings.json`) does not parse; one trailing comma is enough. The deck leaves the file as it is and copies it to `<name>.bak` beside it. If a `<name>.bak` already exists, the deck leaves it alone and the message says `original not copied: <path>.bak already exists and was left as it was` instead. Fix the syntax and run the install again; the command exits with a non-zero status until it succeeds. The deck cannot edit a Devin config that contains comments, so remove them or add the hooks by hand.
- `<path> is a symlink (left unchanged): …` — the config is a symbolic link, as in a dotfiles setup. The deck neither replaces the link nor writes through it. Point it at a regular file, or add the deck's hooks to the linked file yourself.

At startup the same problems are logged instead of printed, and the hooks are not installed.

### An agent's card stops updating, and the daemon log says `refused a status event`

An agent the deck started keeps working in its pane, but its card stays on an old status, and the daemon's log ([Enabling Debug Logs](troubleshooting.md#enabling-debug-logs)) has a line like:

```text
hook socket: refused a status event whose hook capability token does not attest the pane it names … reason="missing_token"
```

Status updates carry the same per-pane token as `work-done` and `delegate`, and the daemon refuses an update that names a pane it started without that pane's token:

- **`missing_token`** almost always means the `dot-agent-deck` on the pane's `PATH` is older than the daemon: [recycle the daemon](troubleshooting.md#recycling-the-daemon) from the binary on your `PATH`, or start the daemon with `DOT_AGENT_DECK_HOOK_PROVENANCE=warn` to accept the updates with a warning ([the token table](troubleshooting-orchestration.md#work-done-dispatch-or-delegate-fails-with-refused--hook-capability-token) has the other codes).
- **`token_names_another_agent`**: the update carried this pane's token but named a different agent than the one the deck started there. Run the agent with the environment the deck gave it.
- **`token_generation_replaced`**: the update carried the token of an agent the deck has since replaced in that pane, usually a leftover process of the previous agent. The card keeps following the current agent; stopping the leftover process ends the log lines.

If an agent was restarted in its pane and its card keeps showing the previous agent, with no such line in the log, make sure `DOT_AGENT_DECK_AGENT_ID` is still set in the agent's environment (a wrapper script that resets the environment drops it), or detach and reattach the TUI (in the desktop app, reconnect to the daemon) to refresh its cards.

Agents you start yourself, outside the deck, need no token: their updates are accepted and, in the TUI, they get a card of their own. The desktop app lists only the agents the deck started ([Agents the deck did not start](session-management.md#agents-the-deck-did-not-start)).

### Manual Management

`hooks install` and `hooks uninstall` take `--agent` with one of `claude-code` (the default), `opencode`, `codex`, `devin` or `antigravity`:

```bash
# Install
dot-agent-deck hooks install                    # Claude Code
dot-agent-deck hooks install --agent opencode   # OpenCode
dot-agent-deck hooks install --agent codex      # Codex (also records trust)
dot-agent-deck hooks install --agent devin      # Devin
dot-agent-deck hooks install --agent antigravity   # Antigravity

# Remove
dot-agent-deck hooks uninstall                    # Claude Code
dot-agent-deck hooks uninstall --agent opencode   # OpenCode
dot-agent-deck hooks uninstall --agent codex      # Codex
dot-agent-deck hooks uninstall --agent devin      # Devin
dot-agent-deck hooks uninstall --agent antigravity   # Antigravity
```

For OpenCode, an explicit install writes the binary it resolves now, replacing the path in an existing plugin file. It writes the plugin into `$XDG_CONFIG_HOME/opencode/` and `$OPENCODE_CONFIG_DIR`, whichever exist, and, once OpenCode 2's directory holds it, removes the deck's copy from `~/.opencode/`; when neither exists, it writes each OpenCode directory that exists, or creates `$XDG_CONFIG_HOME/opencode/plugin/dot-agent-deck.js` (default `~/.config/opencode/…`) when there is none. The same plugin serves OpenCode 1.x and 2 ([OpenCode 1.x and 2.x](installation.md#opencode-1x-and-2x)).

Hooks you uninstall come back the next time the TUI or the daemon starts, while the agent is still detected.

## Integration notices on a card

### A card says the deck integration is out of date, too old, or not connected

The notice under the card's directory says which. While it stands, the agent's messages wait (except under the pre-0.47 notice below).

- `this agent's deck integration is out of date; restart the agent to update it` — the agent loaded an older copy of the deck's OpenCode plugin or Pi extension. Restart the agent; the deck rewrites its integration from the running deck before the agent starts. For OpenCode, when the plugin names another installed copy of `dot-agent-deck`, the deck usually keeps that copy and updates the plugin around it. For Pi, if the notice comes back after a restart, the role's command probably starts Pi through a launcher: declare `agent = "pi"` on the role ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)), or run `dot-agent-deck orchestrator setup` with the same `HOME` and `PI_CODING_AGENT_DIR` as the agent, then restart it.
- `the deck could not update this agent's deck integration: run dot-agent-deck hooks install --agent opencode to see why, then restart the agent` — the deck could not write the agent's plugin files, so restarting alone will not help. The install command prints the file it cannot write; fix its permissions, then restart the agent.
- `the deck could not update this agent's Pi extension: run dot-agent-deck orchestrator setup with the same HOME and PI_CODING_AGENT_DIR as the agent to see why, then restart the agent` — the same for Pi. Run `dot-agent-deck orchestrator setup` in a shell where `HOME` and `PI_CODING_AGENT_DIR` (if the agent sets it) have the values the agent's role gives them; it prints what fails, usually a directory you cannot write to or an extension file that is a symbolic link, which the deck does not write through. Fix that, then restart the agent. The deck's log also names the directory.
- `the dot-agent-deck command this agent runs does not support this deck's integration: upgrade dot-agent-deck, then restart the agent` — the agent's integration runs an older `dot-agent-deck` than the deck. Upgrade it (or point `DOT_AGENT_DECK_BIN` at the current one), then restart the agent.
- `this agent's deck hooks run a dot-agent-deck too old for its messages: run <command>, then restart the agent` — a Claude Code or Codex agent's hooks call a `dot-agent-deck` too old to take deck messages. The command is usually `dot-agent-deck hooks install --agent claude-code` or `--agent codex`, with the deck's own path. Run it, then restart the agent: the command rewrites all of the agent's deck hooks together, while restarting alone does not change them. Until then no doorbell is typed. When the deck cannot name a command, the notice says `upgrade the dot-agent-deck the hooks run, or run hooks install from the copy you want them to use, then restart the agent` instead.
- `this agent's deck integration has not connected yet; its messages wait until it does` — the agent is still starting, or its integration did not load. It clears by itself once the integration connects, and the waiting messages are then delivered. If it stays, restart the agent, or run `dot-agent-deck hooks install --agent opencode` for OpenCode or `dot-agent-deck orchestrator setup` for Pi.

**Hooks from a release before 0.47** never ask for the agent's messages:

- **Claude Code and Codex** show the too-old notice as soon as one of their events reaches the deck, usually when the agent starts. With those hooks the doorbell is still typed into Claude Code, and the agent gets its messages by running the `inbox fetch` it names ([Codex's deck hook or `inbox fetch` shows an error](troubleshooting-messages.md#codexs-deck-hook-or-inbox-fetch-shows-an-error)).
- **Hooks older still** get no notice ([`work-done`, `dispatch` or `delegate` fails with "refused: … hook capability token"](troubleshooting-orchestration.md#work-done-dispatch-or-delegate-fails-with-refused--hook-capability-token) says what they show instead): run `dot-agent-deck hooks refresh`, then restart the agent.
- **Devin** hooks are updated by an upgrade or `dot-agent-deck hooks refresh`; the deck rewrites OpenCode's plugin and Pi's extension each time such an agent starts.

After you upgrade from the TUI, `dot-agent-deck upgrade` or the desktop app, the result says whether it moved the hooks to the new copy ([Installation → Your agents' hooks after an upgrade](installation.md#your-agents-hooks-after-an-upgrade)). Restart an agent that was already running so it loads them.

**Restarting the agent does not hand it the messages that were waiting.** They show as not delivered, an orchestrator is told about each of its tasks so it can delegate them again, a job offered to the agent goes back to its pool, and other messages have to be posted again. An integration that connects without a restart, as for an agent that was still starting, delivers them ([Delivery in the TUI and desktop app](orchestration-delivery.md#delivery-in-the-tui-and-desktop-app)).

### An OpenCode card says to add --standalone, to install the plugin, or to upgrade

When the deck cannot fully support how an OpenCode agent runs, it says so in the notice under the agent's TUI card and in the same row of its desktop tile, in the same words. Each notice starts with what to do; the TUI card gives it up to three rows, and the desktop tile shows it whole. Each goes away once the deck sees the cause is gone, usually after you fix it and restart the agent.

- `Add --standalone to the command or run opencode service set disabled true, then restart: OpenCode 2's shared service hides this agent` — the agent runs OpenCode 2 on the background service every OpenCode 2 on the machine shares, where the deck cannot tell its events from another pane's. The deck adds `--standalone` itself when the command runs `opencode` directly, so a wrapper usually starts it (a script, `devbox run …`). Add `--standalone` to the `opencode` command inside the wrapper, or run `opencode service set disabled true` once for the whole machine, then restart the agent. The notice appears about ten seconds after OpenCode starts.
- `Run dot-agent-deck hooks install --agent opencode, then restart: the deck's OpenCode plugin is not reporting from this agent` — OpenCode is running in the pane, but the deck's plugin has not reported from it for about 45 seconds. Run `dot-agent-deck hooks install --agent opencode`: it prints `Installed OpenCode plugin: <path>` for each file it wrote, or why it could not write one; fix that, then restart the agent. If the notice comes back, check that:
  - the OpenCode the agent runs is one the deck supports ([OpenCode 1.x and 2.x](installation.md#opencode-1x-and-2x));
  - `OPENCODE_CONFIG_DIR` and `XDG_CONFIG_HOME` have the same values in the agent's environment as where you ran the install;
  - the plugin names a `dot-agent-deck` that exists ([Checking that hooks are installed](#checking-that-hooks-are-installed));
  - an OpenCode 2 started through a wrapper has `--standalone` on its `opencode` command, because on the shared service the plugin cannot report at all.
- `Add --standalone to the command (OpenCode 2) or run dot-agent-deck hooks install --agent opencode, then restart: the deck's OpenCode plugin is not reporting` — the same, for an agent whose OpenCode version the deck does not know (usually a wrapper starts it) and which is not running with its own server. Check for OpenCode 2 on the shared service first: add `--standalone` inside the wrapper, or run `opencode service set disabled true` once, then restart. For OpenCode 1.x, or if the notice comes back, follow the previous item.
- `Upgrade OpenCode to 1.18.29 or later, then restart: version <version> is too old for the deck` — the deck's plugin needs OpenCode 1.18.29 or later. Upgrade OpenCode, then restart the agent.

The deck watches an OpenCode agent only when it knows the pane runs OpenCode: when the command starts with `opencode`, when the role declares `agent = "opencode"`, or, for a wrapper with no declared agent, once the plugin first reports from it. An agent the plugin never reports from gets none of these notices, so declare it ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)). The shared-service and version notices also need the OpenCode version: for a wrapper, the deck knows it when the wrapper runs the `opencode` on the agent's `PATH`; otherwise the agent gets only the not-reporting notice that names both fixes.

## Codex

### Codex events not showing

Codex runs only hooks it trusts. The deck records trust for its own hook entries, and only those, in the Codex home's `config.toml`, at startup and whenever it starts a Codex pane, however you launch Codex: a launcher (`devbox run codex-big`, a script, an alias) needs nothing added for its hooks to run. For each pane to report as itself, a launcher needs one setting: see [Two Codex panes report as one](#two-codex-panes-report-as-one).

If a Codex card never shows a tool, a prompt or **Needs Input**, its hooks are not running. Usually the card shows **Thinking** while Codex's screen is changing and **Idle** once it has been still for a few seconds ([Which agents report which status](session-management.md#which-agents-report-which-status)). If instead it stays **Idle** even while Codex works, start with step 2. Check in this order:

1. **Is `codex` on the daemon's `PATH`?** The install is skipped when it is not. `$SHELL -ilc 'command -v codex'` should print a path; if you installed Codex after the daemon started, restart the daemon ([Recycling the daemon](troubleshooting.md#recycling-the-daemon)).
2. **Does the pane's command or your launcher change `CODEX_HOME`, or the folder Codex starts in?** The deck installs and trusts its hooks in the Codex home the pane starts with (`$CODEX_HOME`, else `~/.codex`), for the folder the pane starts in. When the pane's own command changes either, as `CODEX_HOME=/elsewhere codex`, `env CODEX_HOME=/elsewhere codex` or `cd project && codex` do, the deck sees it and shows the status from Codex's screen instead. A launcher script that does the same is invisible to the deck, so the card stays **Idle** even while Codex works: remove the change from the launcher, make it the same home and folder, or make the change in the pane's command instead.
3. **Run the install by hand** to see errors the startup install only logs: `dot-agent-deck hooks install --agent codex`. Then check with [the Codex listing command](#checking-that-hooks-are-installed).
4. **Approve the hooks in Codex** as a fallback: run Codex once and approve the deck's hooks in its `/hooks` review. Codex remembers that trust.

Trust is tied to each hook's exact content. If a hook definition changes after trust was recorded, Codex refuses to run it and the card falls back to coarse status; running the install again records trust for the new content.

**If you turn off one of the deck's hooks** in Codex's `/hooks` list, the deck leaves it off, and the agent's card (TUI) or row (desktop) is missing that hook's detail. `dot-agent-deck hooks install --agent codex` names every deck hook that is turned off, for example:

```text
Trusted hooks: 10
Note: the deck's Codex hook for PreToolUse is turned off in Codex's /hooks list, so Codex reports nothing through it. The deck leaves it off; turn it back on in Codex's /hooks list to restore that detail.
```

The deck's log records the same warning each time it records trust. Turn the hook on again in Codex's `/hooks` list to get the detail back.

While Codex's hooks are not trusted, or if you turn off the deck's `UserPromptSubmit` hook, Codex takes its messages only by running `dot-agent-deck inbox fetch` when you ask it to in its pane. That needs sandbox network access to reach the deck ([Codex as a role or worker](#codex-as-a-role-or-worker-allow-sandbox-network-access)). When Codex's sandbox also keeps it from writing the deck's receipt records, the card or tile says messages may repeat: messages are still delivered, and one may be sent twice. Trust the hooks to restore automatic message hand-over, including at turn end.

### Two Codex panes report as one

A Codex pane the deck starts with a direct `codex` command (by name or by path) reports as itself: its card or tile shows its own status, prompt and tool, and what it sends, such as `work-done`, counts for that pane. For that, the deck starts Codex without Codex's shared background server, so Codex may show a one-line notice at startup saying it is running without the shared background server; that is expected. The TUI and the desktop app behave the same.

Panes can still share the server, and two can report as one, in these cases:

- **A launcher, script or alias**, such as `devbox run codex-big`, a shell script, a command that sets a variable before `codex` (`FOO=1 codex`), or a command with `&&` or `|`. Make the command your launcher finally runs start Codex without the shared server: add `--no-daemon` (Codex 0.156.0 or later), or put `-c 'shell_environment_policy.set={}'` before Codex's other arguments, which Codex 0.155.0 also accepts. A script named `codex` that does not pass on its arguments needs the same change.
- **`--remote`, and Codex's agents overview**, which connect to a shared server on purpose.
- **Panes started before you upgraded the deck**, and a pane a [scheduled task](scheduled-tasks.md) reuses, which keep the mode they started in. Restart the agent to give it its own reports. A shared server already running keeps running, with its connected sessions.

A later Codex release could change how Codex decides to use its shared server.

### Codex as a role or worker: allow sandbox network access

A Codex agent used as an orchestration role or a worker runs `dot-agent-deck delegate …` and `dot-agent-deck work-done …`, which connect to the daemon's local socket. Codex's `workspace-write` sandbox blocks that connection unless network access is allowed, and the pipeline then stops moving while the pane looks healthy.

Give the role a `command` in `.dot-agent-deck.toml` that allows it:

```bash
codex --sandbox workspace-write --ask-for-approval never -c "sandbox_workspace_write.network_access=true"
```

The `-c "sandbox_workspace_write.network_access=true"` override is the part that matters. See [Orchestration](orchestration.md) for role definitions.

If a Codex role sits at Codex's "a new version is available" prompt and never takes its task, add `-c check_for_update_on_startup=false` to its `command` in `.dot-agent-deck.toml` (the TUI and the desktop app both start the role from that `command`). Upgrade Codex yourself instead, for example with `npm install -g @openai/codex@latest`.
