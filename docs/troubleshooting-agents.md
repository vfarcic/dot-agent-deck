# Troubleshooting agents, hooks and status

When an agent will not start in a DOT Deck (`dot-agent-deck`) pane, or its card shows no status, prompt or tool detail, the cause is usually the agent's command or its hooks. The usual fix is `dot-agent-deck hooks install --agent <agent>` followed by restarting the agent; each entry below starts from the message or card you see, in the desktop app and the TUI alike.

Logs, the daemon, upgrades and panes are in [Troubleshooting](troubleshooting.md); deck messages and the doorbell are in [Troubleshooting agent input and messages](troubleshooting-messages.md).

## Spawning agents

### A bare command like `claude`, `opencode`, `pi`, `codex`, `devin` or `agy` fails to spawn

A pane comes up with an error such as:

```text
Unable to spawn claude because it doesn't exist on the filesystem and was not found in PATH
```

The daemon looks up a bare command on the `PATH` it took from your login shell (`$SHELL -ilc`) when it started. The lookup fails when the command is not on your login shell's `PATH`, when you installed the agent or changed `PATH` after the daemon started, or when the shell took longer than 10 seconds to start.

1. Check that your login shell finds it:

   ```bash
   $SHELL -ilc 'command -v claude'
   ```

   If that prints nothing, add the install directory to `PATH` in your shell startup files (for example `~/.profile` or `~/.bashrc`).
2. Restart the daemon so it reads the `PATH` again ([Recycling the daemon](troubleshooting.md#recycling-the-daemon)), then start the agent again.

Or give the agent's full path as the command. If it still fails, the `login-shell PATH` line in the daemon's log ([Enabling Debug Logs](troubleshooting.md#enabling-debug-logs)) shows the `PATH` the daemon adopted.

## Hooks

Hooks are how an agent tells the deck what it is doing: prompts, tool use, waiting for you, finishing. Without them a card still appears, but its status is coarse and it shows no tool or prompt detail. The deck installs them itself when the TUI or the daemon starts, and before it starts an agent, for every agent it detects ([What is installed for each agent](agent-hooks.md#what-is-installed-for-each-agent)). Pi needs no hooks: the deck writes its extension when it starts a Pi pane.

- **The startup install is silent.** Problems go to the log; run [the manual install](#manual-management) to see them.
- **A daemon already running** has not installed hooks for an agent you installed since: restart it ([Recycling the daemon](troubleshooting.md#recycling-the-daemon)) or install by hand.
- **A path with a backslash gets no hooks.** On macOS and Linux, a `dot-agent-deck` installed at a path containing `\` gets no Claude Code, Codex, Devin or Antigravity hooks; install it elsewhere and reinstall the hooks.
- **On native Windows**, Devin shows no status and Claude Code needs version 2.1.139 or newer: see [Which agents work on native Windows](windows.md#which-agents-work-on-native-windows).

### Checking that hooks are installed

Each command prints the binary every deck hook calls. Each line should name an installed `dot-agent-deck` (such as `~/.local/bin/dot-agent-deck`), not a `target/debug` or `target/release` directory or a deleted file; no output means no deck hooks for that agent:

```bash
# Claude Code
grep -oE "('[^']*'|[^\"' ]+) hook --agent claude-code" ~/.claude/settings.json | sort -u

# Codex
grep -oE "('[^']*'|[^\"' ]+) hook --agent codex" "${CODEX_HOME:-$HOME/.codex}/hooks.json" | sort -u

# Devin
grep -oE "('[^']*'|[^\"' ]+) hook --agent devin" "${XDG_CONFIG_HOME:-$HOME/.config}/devin/config.json" | sort -u

# Antigravity
grep -oE "('[^']*'|[^\"' ]+) hook --agent antigravity" ~/.gemini/config/hooks.json | sort -u

# OpenCode (the pinned binary in each plugin file that exists)
grep -h 'const BINARY_PATH' "${XDG_CONFIG_HOME:-$HOME/.config}/opencode/plugin/dot-agent-deck.js" ~/.opencode/plugin/dot-agent-deck.js ${OPENCODE_CONFIG_DIR:+"$OPENCODE_CONFIG_DIR/plugin/dot-agent-deck.js"} 2>/dev/null
```

Then start an agent in the deck and check that its card shows its prompt and tools.

### A newly installed agent never changes status

The agent works, but its card stays on a coarse status with no prompt or tool detail. Hooks are written only for agents the deck detects: Claude Code once `~/.claude` exists, OpenCode by its config directory, Codex, Devin and Antigravity (`agy`) by their command on the daemon's `PATH`. Claude Code's very first run, an agent not on the daemon's `PATH`, an agent behind an unrecognised launcher, or an unwritable settings file can leave it without them.

1. Install them: `dot-agent-deck hooks install --agent <claude-code|opencode|codex|devin|antigravity>`.
2. Restart the agent (close its pane and start it again): agents read hooks when they start.
3. Check with [Checking that hooks are installed](#checking-that-hooks-are-installed).

### An Antigravity card shows a sign-in, never shows Needs Input, or shows no detail

- **`Sign in required` or `Finish setup`:** run `agy` yourself in a terminal outside the deck, as the daemon's user, finish its screens and sign in, then restart the agent from the deck ([Antigravity CLI](agent-hooks.md#antigravity-cli)).
- **Never shows Needs Input, or stays Working after an interrupt:** an `agy` started from a shell in a pane is read from its first prompt on, so send one. To read it from the start, make `agy` the pane's command, or add `agent = "agy"` to a role that runs a launcher ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)). A launcher that clears or changes `AGY_CLI_OSC7501=on` turns the status report off.
- **Idle but never a prompt or tool:** `agy` runs the hook from its first prompt. If that does not help, run `dot-agent-deck hooks install --agent antigravity`, turn the `dot-agent-deck` hook on in `agy`'s `/hooks` list if it is off, and restart the agent.

### A hook fails with `not found` and names a path you never typed

```text
Stop hook error: /bin/sh: 1: /home/you/code/dot-agent-deck-pr-356/target/release/dot-agent-deck: not found
```

The hook names a deck binary that is gone, usually a build directory removed by `cargo clean` or with a git worktree.

1. **Start the deck once** (`dot-agent-deck`, or restart the daemon): it rewrites a hook whose binary is missing.
2. **Or reinstall:** `dot-agent-deck hooks install`, with `--agent codex`, `opencode`, `devin` or `antigravity` for the others.
3. **If the install refuses**, no installed deck exists to point at: [install one](installation.md) and run it again.

A hook whose binary still exists keeps calling it; run `dot-agent-deck hooks install` from the copy you want to switch. The desktop app opened from its disk image on macOS installs no hooks and says `Move DOT Deck (Agent Deck.app) to /Applications and reopen it to turn agent hooks on.`

### The deck says an agent's hooks run an older dot-agent-deck

```text
⚠ Claude Code, Codex hooks run dot-agent-deck 0.45.1 (/opt/homebrew/bin/dot-agent-deck); this deck is 0.46.0 — Run: brew upgrade dot-agent-deck
```

The desktop app shows this under a daemon's header, the TUI at the bottom of the dashboard. Two copies are installed and only one was upgraded, so those agents' hooks call the older one and miss what it cannot send. Do what the notice says (`brew upgrade dot-agent-deck`, or the `hooks install` command it shows), restart those agents, and check with [Checking that hooks are installed](#checking-that-hooks-are-installed). The notice goes within about a minute. [When hooks run an older copy](agent-hooks.md#when-hooks-run-an-older-copy) explains every form of it. Pi is not named in this notice; see [A card says the deck integration is out of date, too old, or not connected](#a-card-says-the-deck-integration-is-out-of-date-too-old-or-not-connected).

### An agent's config file cannot be edited

`dot-agent-deck hooks install` or `hooks uninstall` fails with:

- `<path> is not valid JSON (left unchanged, original preserved at <path>.bak): …` — fix the syntax (one trailing comma is enough) and run it again. A Devin config with comments cannot be edited: remove them or add the hooks by hand.
- `<path> is a symlink (left unchanged): …` — point it at a regular file, or add the deck's hooks to the linked file yourself.

At startup the same problems are only logged.

### An agent's card stops updating, and the daemon log says `refused a status event`

```text
hook socket: refused a status event whose hook capability token does not attest the pane it names … reason="missing_token"
```

Status updates carry the same per-pane token as `work-done` and `delegate`:

- **`missing_token`**: the `dot-agent-deck` on the pane's `PATH` is older than the daemon. [Recycle the daemon](troubleshooting.md#recycling-the-daemon) from that binary, or start it with `DOT_AGENT_DECK_HOOK_PROVENANCE=warn` ([the token table](troubleshooting-orchestration.md#work-done-dispatch-or-delegate-fails-with-refused--hook-capability-token)).
- **`token_names_another_agent`**: run the agent with the environment the deck gave it.
- **`token_generation_replaced`**: a leftover process of the pane's previous agent; stop it.

If a restarted agent's card keeps showing the previous agent with no such line, check that a wrapper script does not drop `DOT_AGENT_DECK_AGENT_ID`, or reconnect the client. Agents you start outside the deck need no token ([Agents the deck did not start](session-management.md#agents-the-deck-did-not-start)).

### Manual Management

```bash
dot-agent-deck hooks install                       # Claude Code (the default)
dot-agent-deck hooks install --agent opencode      # also: codex (records trust), devin, antigravity
dot-agent-deck hooks uninstall --agent <agent>     # remove them
```

Hooks you uninstall come back the next time the TUI or the daemon starts, while the agent is detected. [Install, refresh or remove them by hand](agent-hooks.md#install-refresh-or-remove-them-by-hand) covers `hooks refresh` and where OpenCode's plugin goes.

## Integration notices on a card

### A card says the deck integration is out of date, too old, or not connected

While the notice stands, the agent's messages wait.

- `this agent's deck integration is out of date; restart the agent to update it` — restart the agent; the deck rewrites its OpenCode plugin or Pi extension first. If a Pi notice returns, its role starts Pi through a launcher: declare `agent = "pi"` on the role ([Declaring the agent behind a launcher command](orchestration-config.md#declaring-the-agent-behind-a-launcher-command)).
- `the deck could not update this agent's deck integration: run dot-agent-deck hooks install --agent opencode to see why, then restart the agent` — the install prints the file it cannot write; fix its permissions.
- `the deck could not update this agent's Pi extension: run dot-agent-deck orchestrator setup with the same HOME and PI_CODING_AGENT_DIR as the agent to see why, then restart the agent` — run it with the agent's `HOME` and `PI_CODING_AGENT_DIR`; it names the unwritable directory or symlinked file.
- `the dot-agent-deck command this agent runs does not support this deck's integration: upgrade dot-agent-deck, then restart the agent` — upgrade it, or point `DOT_AGENT_DECK_BIN` at the current one.
- `this agent's deck hooks run a dot-agent-deck too old for its messages: run <command>, then restart the agent` — usually `dot-agent-deck hooks install --agent claude-code` or `--agent codex`. Restarting alone does not change the hooks. Hooks from a release before 0.47 still get messages through the doorbell's `inbox fetch`; hooks older still show no notice: run `dot-agent-deck hooks refresh`.
- `this agent's deck integration has not connected yet; its messages wait until it does` — the agent is starting; it clears itself. If it stays, restart the agent, or run `dot-agent-deck hooks install --agent opencode` (OpenCode) or `dot-agent-deck orchestrator setup` (Pi). What went wrong is in `plugin-errors.log` in the deck's state directory (`~/.local/state/dot-agent-deck/` by default).

**A restart does not hand the agent the messages that were waiting**: they show as not delivered and an orchestrator is told about its tasks ([Restarting an agent ends delivery to it](orchestration-delivery.md#restarting-an-agent-ends-delivery-to-it)). After an upgrade, restart running agents so they load the new hooks ([Your agents' hooks after an upgrade](upgrading.md#your-agents-hooks-after-an-upgrade)).

### An OpenCode card says to add --standalone, to install the plugin, or to upgrade

Both clients show the same words; each notice clears once the cause is fixed and the agent restarted.

- `Add --standalone to the command or run opencode service set disabled true, then restart: OpenCode 2's shared service hides this agent` — a wrapper (a script, `devbox run …`) starts OpenCode 2 on its shared service. Add `--standalone` to the `opencode` command inside the wrapper, or run `opencode service set disabled true` once.
- `Run dot-agent-deck hooks install --agent opencode, then restart: the deck's OpenCode plugin is not reporting from this agent` — run it; it prints `Installed OpenCode plugin: <path>` for each file, or why it could not. If it returns, check the OpenCode version is supported ([OpenCode 1.x and 2.x](agent-hooks.md#opencode-1x-and-2x)), that `OPENCODE_CONFIG_DIR` and `XDG_CONFIG_HOME` match the agent's environment, that the plugin names an existing `dot-agent-deck`, and `--standalone` for OpenCode 2 behind a wrapper.
- `Add --standalone to the command (OpenCode 2) or run dot-agent-deck hooks install --agent opencode, then restart: the deck's OpenCode plugin is not reporting` — the version is unknown: try `--standalone` first, then the previous item.
- `Upgrade OpenCode to 1.18.29 or later, then restart: version <version> is too old for the deck`.

A wrapper with no declared agent gets no notice until the plugin reports from it; add `agent = "opencode"` to its role.

## Codex

### Codex events not showing

Codex runs only hooks it trusts; the deck records trust for its own hooks in the Codex home's `config.toml` at startup and whenever it starts a Codex pane, launchers included. If a Codex card never shows a tool, a prompt or **Needs Input**, check in order:

1. **Is `codex` on the daemon's `PATH`?** `$SHELL -ilc 'command -v codex'`; if you installed Codex after the daemon started, [recycle the daemon](troubleshooting.md#recycling-the-daemon).
2. **Does a launcher change `CODEX_HOME` or the start folder?** A launcher script that does is invisible to the deck, so the card stays **Idle** while Codex works. Remove the change, or make it in the pane's command (`CODEX_HOME=/elsewhere codex`, `cd project && codex`), which the deck sees.
3. **Run `dot-agent-deck hooks install --agent codex`** to see errors, then check with [the listing command](#checking-that-hooks-are-installed).
4. **Approve the hooks** in Codex's `/hooks` review as a fallback.

A deck hook you turned off in Codex's `/hooks` list stays off, and the install names it (`Note: the deck's Codex hook for PreToolUse is turned off in Codex's /hooks list, …`); turn it on to get the detail back. While the hooks are untrusted, or `UserPromptSubmit` is off, the deck's notice asks Codex to run `dot-agent-deck inbox fetch` itself, which needs [sandbox network access](#codex-as-a-role-or-worker-allow-sandbox-network-access). If untrusted hooks leave a message waiting, the card says `waiting: ask the agent to run dot-agent-deck inbox fetch; …`.

### Two Codex panes report as one

A Codex pane started with a direct `codex` command reports as itself, because the deck starts it without Codex's shared background server (Codex may print a one-line notice about that). Panes can still share it and report as one, with a command one of them runs shown on the other's card, when:

- **A launcher, script or alias** starts Codex (`devbox run codex-big`, `FOO=1 codex`, a command with `&&` or `|`): add `--no-daemon` (Codex 0.156.0 or later), or `-c 'shell_environment_policy.set={}'` before Codex's other arguments, to the command the launcher runs.
- **`--remote` or Codex's agents overview** is used, which share a server.
- **The pane was started before a deck upgrade**, or is reused by a [scheduled task](scheduled-tasks.md): restart the agent.

### Codex as a role or worker: allow sandbox network access

Codex's `workspace-write` sandbox blocks `dot-agent-deck delegate` and `work-done` from reaching the daemon's socket, so the pipeline stops while the pane looks healthy. Give the role a `command` in `.dot-agent-deck.toml` that allows it:

```bash
codex --sandbox workspace-write --ask-for-approval never -c "sandbox_workspace_write.network_access=true"
```

If a Codex role sits at Codex's "a new version is available" prompt, add `-c check_for_update_on_startup=false` to its `command` and upgrade Codex yourself (`npm install -g @openai/codex@latest`).
