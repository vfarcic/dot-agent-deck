# Troubleshooting internals

The published [`docs/troubleshooting.md`](../troubleshooting.md) says what a user sees and what to do about it. This page keeps the mechanisms and reasoning behind those entries, which PRD #1419's rewrite took off the user page (Decision 3: internals only where diagnosis needs them). Read it before changing the behaviour an entry describes, so the entry and the code move together.

Material already recorded elsewhere in `docs/develop/` is linked rather than repeated.

## Hook installers

**Write safety.** Every installer does a read-modify-write of a file the user also edits. The Claude Code (`src/hooks_manage.rs`) and Devin (`src/devin_hooks_manage.rs`) installers serialise that under an in-process mutex and publish atomically (temp file in the same directory, then `rename`), so a crash mid-write cannot leave a truncated file. The published file keeps its existing permissions; a file the deck creates is owner-only. Only the deck's own commands are touched: a user handler sharing a rule object with a deck command stays, with its matcher, through both install and uninstall. A user hook that merely mentions `dot-agent-deck` is not deck-owned; ownership is an exact match on `<executable> hook --agent <agent>`, with or without the `DOT_AGENT_DECK_BIN` wrapper in front of it (PRD #1497, `platform::paths::HOOK_BIN_OVERRIDE_PREFIX`), or the legacy `<executable> hook` shape.

**Unparseable and symlinked configs are refused, not clobbered.** `load_settings_or_refuse` backs the bytes up with `agent_hook_config::backup_malformed` (appending `.bak` to the file name, owner-only, never following a symlink planted at that name) and errors in both directions; issue #522 removed the lenient reader that let `uninstall` truncate a bad file to `{}`. `refuse_symlinked_destination` refuses a symlinked destination because a `rename` publish would replace the link with a regular file (orphaning the dotfiles copy), and writing through it would write outside the directory the deck was pointed at. Devin documents its config as JSON with comments, which `serde_json` cannot round-trip, so such a config is refused the same way.

**Codex trust.** Codex runs only hooks it trusts. The deck records trust scoped to exactly its own hook entries, pinned to each hook's content hash, in the Codex home's `config.toml`, and edits that file surgically so comments, model choice and user trust records survive byte for byte. It never trusts a hook it did not author, and it deliberately does not use `--dangerously-bypass-hook-trust`, which is invocation-global. Trust pinned to content fails closed: a changed definition is refused by Codex until the install re-records it. `src/codex_hooks_manage.rs`'s module comment has the full reasoning. `codex_home()` resolves `$CODEX_HOME`, else `$HOME/.codex`, and returns `None` when neither is set rather than guessing a third-party tool's home; it has no Windows branch, so on Windows, where `$HOME` is normally unset, Codex hooks install only when one of the two is set.

**Where hooks point (PRD #381, issues #1140, #1372).** `platform::paths::durable_binary_path` decides the executable a hook names, in this order: the running binary if it is itself an installed location; an installed name (`~/.local/bin` or a `$PATH` entry) that resolves to the running binary; `~/.local/bin/dot-agent-deck`; the first durable match on `$PATH`; and finally, as a last resort, the running binary pinned with a warning. A cargo build artifact is refused at every step, and when nothing else exists the install fails rather than write it. The last-resort arm exists for a machine whose only deck is the running binary, such as a packaged desktop app starting its bundled sidecar with no CLI installed. Every step also requires a path only the user and root can change, judged through symlinks and every directory above the file; a candidate failing that is skipped, and a last resort failing it is refused ([Hook binary trust](hook-binary-trust.md), issue #732).

**Repair only what is unusable.** Startup rewrites a deck-owned hook only when its binary is confirmed missing. A hook whose binary still works is left alone even when it differs from what the deck would write, because a user's wrapper or a deliberately used second checkout is not something a startup should repoint. The consequence is that two genuine installs each keep a rule, and the agent fires two deck hooks per event. The OpenCode plugin carries its pin as `const BINARY_PATH = …`; the auto-install regenerates the file (so template changes land) and carries a usable pin over.

**Why both processes install.** Issue #1157: the packaged desktop app starts `daemon serve` from its sidecar and never runs a TUI, so hooks installed only by the TUI left desktop-only users without hook-driven status. `daemon serve` now runs every registry entry's `startup_auto_install` after applying the login-shell `PATH` (so presence is detected against the daemon's real `PATH`), and the TUI still runs the same loop. Every installer is idempotent.

## Login-shell PATH capture

PRD #170. The daemon spawns pane commands by resolving a bare command against its own `PATH`. At `daemon serve` startup it runs `$SHELL -ilc` (interactive, so installers' `PATH` lines after the non-interactive guard in `~/.bashrc` are seen) with a 10 s `CAPTURE_TIMEOUT`, and sets the result into its own environment in the single-threaded window before the tokio runtime exists (the `set_var` soundness condition). On failure it keeps the inherited `PATH`. The capture runs before the daemon binds its endpoint, which is why `DAEMON_START_POLL_TIMEOUT` is derived from `CAPTURE_TIMEOUT` plus 5 s: a slow but healthy shell must not make the lazy-spawn launcher give up on a daemon that is about to bind.

## Logging

`DOT_AGENT_DECK_LOG`'s default is resolved per platform (issue #1135): on Windows the Unix literal `/tmp/dot-agent-deck.log` is rooted but driveless and resolved to `\tmp\…` on the current drive, which usually does not exist, and because the opener creates the file but not its parent, nothing was logged. The writer must stay a synchronous `std::fs::File` (never a non-blocking appender thread), because on `daemon serve` logging is initialised immediately before the login-shell `set_var`.

`RUST_LOG` precedence (issue #605): `logging::env_filter` builds `error,dot_agent_deck=info,<RUST_LOG>`. The obvious spelling, `from_default_env().add_directive("dot_agent_deck=info")`, had it backwards: `add_directive` replaces an equally specific directive, so a user's `dot_agent_deck=debug` was discarded.

## Version handshake

On every launch the TUI performs a build-version handshake with the daemon (PRD #103, #161; `src/build_version_handshake.rs`). With no agents running the older daemon is restarted silently, because there is nothing to lose. With agents running and a terminal, the prompt names the agents and takes a single key: `s`/`S` without Ctrl restarts, any other key keeps the daemon (never strand the agents). Without a terminal it prints the recovery hint and exits non-zero. Under an attach-protocol skew (issue #405) the decline key is relabelled because declining exits instead of attaching. Daemon-supplied strings (build id, agent names) go through `sanitize_for_prompt` before rendering. [`versioning.md`](versioning.md) covers what counts as a contract break.

## Hook capability tokens

[`hook-provenance.md`](hook-provenance.md) has the design, the threat it closes (another same-uid process signalling as a pane after reading its id from `daemon status`) and the history of the acknowledgement: `work-done` and `dispatch` read no reply until issue #1129, so a refused report exited 0 and was visible only in the daemon log. The acknowledgement says the message was admitted, not that the work succeeded: `dispatch`'s is written at the gate, before the handler runs, and `work-done`'s once its report is queued for delivery, before it is written into the orchestrator's pane. The `DOT_AGENT_DECK_HOOK_PROVENANCE` policy treats anything other than an exact, case-insensitive `warn` as enforce, so a typo fails safe.

## Orphaned orchestration roles

The role maps live in daemon memory only; [`daemon-teardown-paths.md`](daemon-teardown-paths.md) covers the teardown paths and their disclosure. Restoring the maps from disk on restart was considered and rejected: a restart kills the PTYs the daemon owned, so most panes in such a file would be dead, and a restored entry pointing at a dead pane would turn an honest refusal into a delegate that routes into nothing. PRD #1790 Stage 4 registers a role again only for an agent the restart brought back and confirmed in its seat, from its launch record ([`agent-restore.md`](agent-restore.md#teams-stage-4)), which avoids that. The failure is expensive because it surfaces only when someone next delegates, which for an orchestrator can be hours into a run; that is why the card is marked `orphaned` (TUI only today) and why `daemon stop` refuses while roles are live that would not come back with their conversation (issue #770).

## Pane reconnect and give-up

`src/embedded_pane.rs`: when an agent goes away, the TUI looks it up again and re-attaches, which makes an ordinary respawn invisible. It gives up after `REATTACH_MAX_EMPTY_SESSIONS` (3) consecutive attaches that produce no output (`PaneLostReason::AgentKeptCrashing`, log reason `empty-sessions`), or when no live agent claims the pane within `REATTACH_LOOKUP_TOTAL_BUDGET` (10 s, derived from the respawn handover worst case). The latter logs one of `daemon-unreachable`, `attach-failing` or `no-live-agent`, chosen by the same branch order as the reported error so the two never disagree. The user-facing pane text is `AgentGone` for all three; a distinct daemon-unreachable message would change rendered strings and was left for its own change.

## Pane size and replay

A PTY has one window size, so two clients cannot see one live agent at different sizes. The daemon's focus-then-smallest policy is described in [`rendering-contract.md`](rendering-contract.md) (PRD #882, #1105) and, from the desktop's side, in [`desktop-gui.md`](desktop-gui.md), including `FOCUS_REAPPLY_INTERVAL` (250 ms). On a size change the daemon drops the replay ring, because those bytes were drawn for the old grid and replaying them into a differently sized screen produces overlapping text and stray strips at the right edge; a missing history was preferred to a scrambled one.

## Card grid overflow

Issue #588: the dashboard chooses the number of card columns and the card size together, widening to more columns when that is what it takes to show every card, so the `(↑a ↓b)` indicator appears only on a window too small for the cards at any layout. The indicator counts cards, not rows, and is styled apart from the title because the issue was a report of the overflow being invisible.

## Keyboard enhancement

PRD #227: the TUI pushes `KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES` only, and only when crossterm's `supports_keyboard_enhancement()` answers yes. It deliberately does not request `REPORT_ALL_KEYS_AS_ESCAPE_CODES`, which would re-encode ordinary text keys as CSI u and change how every dashboard binding arrives. The pop on exit (normal and panic paths) runs only if this process pushed, since an unmatched pop inside a multiplexer can discard another program's flags.

## Detail moved off the published troubleshooting pages (issue #2664)

Issue #2664 split the published troubleshooting page into [`troubleshooting.md`](../troubleshooting.md), [`troubleshooting-agents.md`](../troubleshooting-agents.md), [`troubleshooting-messages.md`](../troubleshooting-messages.md) and [`troubleshooting-orchestration.md`](../troubleshooting-orchestration.md), and trimmed each to what a user does, sees and configures (CLAUDE.md rule 21). The detail below was on the user page before that trim. It describes behaviour as the page stated it at the time; check the code before relying on a number here.

### Hook install edge cases

- **Unsafe entries another copy left behind.** On macOS and Linux, the next install replaces a hook entry for a path that contains a backslash with a safe entry, or removes it from a Codex or Devin hook event the deck no longer installs. An entry whose path contains shell metacharacters such as `;` or `$(` is rewritten so they are not run as commands. The user page says only that "an unsafe hook entry another copy left behind is fixed by the next install".
- **One entry per event.** The pre-split page said that a hook whose binary still exists keeps calling that copy "until an installed copy of a newer release starts and switches the hooks to itself", and that "there is still one deck entry per event either way". The [Hook installers](#hook-installers) section above says two genuine installs can each keep a rule. The trimmed page drops the one-entry sentence; reconcile the two against `src/hooks_manage.rs` before restoring either claim.
- **Codex trust-record cleanup.** Codex keeps the trust records under `[hooks.state]` in its `config.toml`, one per hook position in `hooks.json`. When the deck's hook moves to a different position, the deck removes the record it left at the old one the next time it records trust. It does not remove a record for one of the user's own hooks, for another Codex home's hooks, or for a position Codex still lists, and it removes nothing while Codex reports a warning or an error about the user's hook files.
- **OpenCode plugin pin.** When the plugin names another installed copy of `dot-agent-deck`, the deck usually keeps that copy and updates the plugin around it; a newer installed copy of the deck can replace it instead.

### The stale-hook notice ("hooks run an older dot-agent-deck")

How the notice clears, as the pre-split page described it:

- The deck reads the agents' hook settings again every minute, and also clears a notice as soon as the copy it names sends an event as a current release.
- A notice about a copy the hooks are still set up to call stays, even while that copy sends nothing.
- A copy the agent's own hook settings do not name (for example one a project's settings call) is known only from its events, so its notice goes away with one of the agent's events once that copy has sent nothing for at least five minutes.
- Hook settings that call the deck by name alone cannot be attributed to a copy until the agent sends an event; a copy too old to report its version then raises a notice naming the command as written.
- Restarting the daemon makes it check the copies the hooks are set up to call again; the notice stays while the copy it names is still older.

### Pre-0.47 hooks and deck messages

Hooks from a release before 0.47 never ask for the agent's messages. When their events carry the hook capability token, the card shows the too-old notice as soon as one reaches the deck, for Claude Code and for Codex alike. With those hooks the doorbell is still typed into Claude Code, and the agent fetches with the `dot-agent-deck` the daemon runs from; an older `inbox fetch` takes nothing. Hooks older still carry no token, so the deck cannot confirm which agent their events come from and shows no notice ([hook-provenance.md](hook-provenance.md)).

### Doorbell waiting rules in full

The user page lists the common cases. The full set the page used to carry:

- The doorbell waits while the agent is busy, a permission or dialog answer is needed, its input box shows anything, a menu or dialog covers it, after Claude Code starts until its input box is on screen or it ends a turn, for about seven seconds after Codex's empty input box first appears, and after Antigravity starts until it reports that its input box is up.
- It waits once anything has been typed into the input box since the deck last knew it was empty, even if the box looks empty again. The deck's own line, once the agent took it, does not count as typing.
- Where the deck cannot check the box, clearing the box does not make it ring.
- **Antigravity answers.** Answering a prompt or dialog, such as the folder-trust question `agy` asks in a new folder, does not count as typing when it is answered with one key (its number, Enter or Esc, after moving with the arrow keys if wanted), in the pane or from the card, nothing is pressed after that key, and nothing was typed into the box before the prompt appeared. Any other key while it is up (a letter, a paste), or any key after the answering one (an arrow included), counts. When `agy` takes a prompt sent with Enter and nothing was typed after it, the deck knows the box is empty again.
- A `doorbell off` line naming `unknown_release` is written at a Claude Code or Codex start before the deck has read the version; nothing is logged when the doorbell comes back on.
- For `unknown_release` with `closed at first prompt`, the page listed causes as examples, not a diagnosis, and noted that restarting the same way again does not help.

### Input holds during an input-box check

- **No time limit on a Claude Code check.** While the card says the agent "hasn't come back", letters still appear up to about 4 KB; `Enter`, `Backspace`, `Ctrl+C` and the other keys that wait for a check, and anything after them or after those 4 KB, are kept. With an editor the check opened in its own window, or a line editor such as `ed`, more than about 4 KB typed without `Enter` waits until the editor closes. The hold keeps up to 1024 separate inputs or 1 MiB; past that the card says `input held: too much typing is waiting; the rest is paused`.
- **Refused `Ctrl+G`.** Each refused write shows its own notice, so pressing `Ctrl+G` several times can show it several times, and the TUI stays in the pane. The deck keeps typing instead of refusing when it cannot tell how the editor ended, or, in a Codex pane, when the editor ended before the deck saw it running.
- **Discarded held typing.** The `not delivered: your held typing; …` line counts only what the user typed, not an answer the deck was sending. Replacing the agent again while nothing is held does not clear it.
- **Editor helper lifetime.** A daemon that set the Claude Code editor helper up keeps it where it is until the daemon restarts. Each time a daemon sets the helper up, it removes the copies that daemons no longer running left there, keeping any that a running program might still use.

### The restart notice in the TUI

- The notice has a row of its own above the footer's buttons, so a filter or rename being typed does not hide it. Help or a dialog opens above it when the dialog fits there; a dialog that would lose part of itself in that space covers the notice while it is open.
- `a` lists every agent, wrapping long names; in a terminal too short for the list it asks for a taller terminal. The list behind `a` also mentions interrupted items, and the desktop app adds that line to its notice. The desktop notice scrolls when the list is long.
- An agent outside an orchestration started on the restarted deck while the TUI was still reconnecting gets a card of its own; the selection moves as it does when a card is closed.
- The small-terminal confirmation protection (`Down`, `Enter` and Stop's `y` doing nothing on a choice not fully shown) does not yet cover the Schedules manager's delete confirmation, the star prompt or the directory picker ([issue #1799](https://github.com/vfarcic/dot-agent-deck/issues/1799)).
- The TUI builds no tab or role cards for an orchestration started while it was reconnecting ([issue #1800](https://github.com/vfarcic/dot-agent-deck/issues/1800)); the user page gives the Detach-and-restart workaround.
- "That agent is gone (the deck restarted)" covers opening or focusing an agent, typing into it, closing, renaming or messaging it, sending it the configuration request, retrying or cancelling one of its messages, and, in the desktop app, answering its question or having its replies read aloud by voice.
- Restoring an agent from Interrupted work tells a Claude Code agent that the deck restarted.

### Smaller details

- **Replay after a resize.** Switches between clients within about a quarter of a second count as one resize, so the replay ring is dropped once ([Pane size and replay](#pane-size-and-replay)).
- **Editing-shortcut history.** Earlier desktop apps sent nothing for `⌘←` and `⌘→`, deleted one character for `⌘⌫` and `Ctrl+Backspace`, and typed `Ctrl+V` into the agent on Windows instead of pasting; on a Mac they deleted one character, or nothing, for `Ctrl+Backspace` and `Ctrl+Delete`, and on Windows and Linux `Alt+Delete` made Claude Code delete everything after the cursor. Earlier TUIs deleted one character for `Ctrl+Backspace`, `Ctrl+Delete` and `⌘⌫`, and in some agents `⌥⌦` deleted one character and `Alt+←` / `Alt+→` moved one, while others typed `[3~`, `[D` or `[C` into the prompt.
- **Inbox refusal notice.** In the TUI, when the window is too short for the whole `Messages can't reach this agent` notice, it says to make the window taller, unless the window is too small even for that line.
- **`inbox fetch` output.** `inbox fetch` prints its error where it was run, so a model that ran it sees it. When part of a message was printed before the output closed, the deck offers it again marked as a possible repeat.
- **Codex shared server.** After a deck upgrade, Codex panes started with a direct `codex` command no longer use a shared server that was already running; sessions connected to it stay connected. Whether this holds depends on how Codex decides to use its shared server.

### Second trim of the troubleshooting pages

The second trim of issue #2664 cut the four published troubleshooting pages to symptom, message and fix, linking to the page that owns each feature ([`orchestration-delivery.md`](../orchestration-delivery.md), [`agent-hooks.md`](../agent-hooks.md), [`remote-upgrade.md`](../remote-upgrade.md), [`interrupted-work.md`](../interrupted-work.md), [`installation.md`](../installation.md#recycling-the-local-daemon)). Facts it dropped from the user pages that no other page records:

- **Claude Code hook events.** The deck writes `SessionStart`, `SessionEnd`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `Notification`, `Stop`, `PreCompact`, `SubagentStart` and `SubagentStop`, plus `StopFailure` and `PostToolUseFailure` from Claude Code 2.1.78 and `PermissionRequest` from 2.1.136. An install removes the deck's entries from hook types it no longer installs (after a downgrade below 2.1.78, for example).
- **`DOT_AGENT_DECK_BIN` in hooks.** On macOS and Linux an agent started with `DOT_AGENT_DECK_BIN` set to an absolute path reports through that binary; a relative value is ignored. On Windows, Claude Code and Codex hooks always run the installed binary. The hook-listing `grep` commands on the user page leave a `DOT_AGENT_DECK_BIN` wrapper out of what they print.
- **OpenCode watching.** The deck watches an OpenCode agent for the integration notices only when the command starts with `opencode`, the role declares `agent = "opencode"`, or the plugin has reported from a wrapper once. The shared-service and version notices also need the OpenCode version, which for a wrapper the deck knows only when the wrapper runs the `opencode` on the agent's `PATH`. The shared-service notice appears about ten seconds after start, the not-reporting notice after about 45 seconds of silence.
- **Codex trust and content.** Trust is tied to each hook's exact content, so a changed definition falls back to coarse status until the install records trust again. When Codex's sandbox keeps it from writing receipt records, the card says messages may repeat.
- **Attach-protocol mismatch in the TUI.** `Ctrl+w` on a pane of a daemon on another attach protocol says `Closed this pane here only: the daemon now speaks attach protocol vN, not this deck's vM, so the agent it showed could not be checked or stopped and may still be running`; the footer goes once a daemon on the TUI's protocol answers. The desktop app refuses a replacement daemon it could misread the same way unless **Connect anyway** was chosen.
- **Pane size.** A TUI release from before focus claiming never claims focus, so it shows an agent at the desktop's size while the desktop app has focus.
- **Doorbell and `turned_off`.** On Claude Code 2.1.296 or later its own wake-up delivers without the doorbell (`hooks install`, restart, `daemon status` shows `native`). An orchestrator told about a hold keeps the first reason it was given. A cause that can clear by itself (`input_mode_unverified`, `input_mode_stale`, `input_mode_cooked`) writes no `doorbell off` line, only a `doorbell hold` line after `cannot_type`. A broken symlinked `config.toml` makes `config get` print the default `true` while the doorbell stays off; one too large shows the file's own value.
- **Codex `editor` directory.** The deck never creates Codex's home and never changes an existing `editor` directory's permissions.
- **Saved reports.** Other programs running as the user, agents included, can read and write `retained-reports/`. A dispatch message held only in memory is retried on disk; a worker report that cannot be written is refused instead.

## Detail cut from the user pages in the third trim (PRD #2662)

A third trim made room under the `llms-full.txt` cap for PRD #2662's pages. It took these points off the troubleshooting pages and [Message Delivery](../orchestration-delivery.md); they still describe the behaviour.

- **Scroll-back after a resize** (`docs/troubleshooting.md`). A resize discards the history kept for clients that attach later, since it was drawn for the old size.
- **A Claude Code agent holding typing** (`docs/troubleshooting-messages.md`). The check it waits on has no time limit.
- **Who may make inbox requests.** The deck accepts an agent's inbox requests only from a process carrying that pane's deck environment, running as the deck's user.
- **Ringing an agent that reads busy.** After 15 minutes with nothing from the agent, the deck rings anyway if the agent's box is empty and ready: that is how an agent stopped mid-turn with Esc, which can leave its card busy, still gets its next message.
- **Status-event tokens** (`docs/troubleshooting-agents.md`). Status updates carry the same per-pane token as `work-done` and `delegate`.
- **Hooks older than the out-of-date notice.** Hooks from a release before 0.47 still get messages through the doorbell's `inbox fetch`; hooks older still show no notice.
- **Codex hook trust.** The deck records trust for its own hooks in the Codex home's `config.toml` at startup and whenever it starts a Codex pane, launchers included.
- **Delivery retries and the Codex doorbell** (`docs/orchestration-delivery.md`). An uncertain delivery is sent again at most twice before `✉ delivery uncertain`. The Codex doorbell is typed at the earliest about seven seconds after Codex's empty box first appears.
- **Claude Code hooks by version** (`docs/agent-hooks.md`). The `StopFailure` hook (for **Error** and **Blocked**) and `PostToolUseFailure` are installed only when `claude --version` reports 2.1.78 or newer.
- **Separate Codex panes** (`docs/troubleshooting-agents.md`). A Codex pane started with a direct `codex` command reports as itself because the deck starts it without Codex's shared background server.
- **Telling `Ctrl+M` from `Enter`** (`docs/keyboard-shortcuts.md`). Ghostty, kitty, WezTerm and iTerm2 tell them apart with CSI u reporting.
