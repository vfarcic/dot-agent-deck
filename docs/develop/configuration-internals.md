# Configuration internals

Maintainer notes on how the deck's configuration files and environment variables behave, moved out of the published `docs/configuration.md` when that page was rewritten for the user's agent (PRD #1419). The user page says what to set and how to check it; this page records the mechanisms and the gaps behind it.

## Endpoint directory and relocation

When `XDG_RUNTIME_DIR` is unset, both endpoints (`hook.sock`, `attach.sock`) go in `<temp dir>/dot-agent-deck-{uid}/`, created at mode `0700` (issue #1121). The root is `std::env::temp_dir()`, not a literal `/tmp`, so on macOS it is under `$TMPDIR` (`/var/folders/…`). The directory exists so that another local uid cannot create an entry at the endpoint path: under `/tmp`'s sticky bit the deck could not unlink a squatted entry, and the daemon's `bind(2)` would fail with `EADDRINUSE` until root or the squatter cleared it.

The directory's own name is predictable, so another uid can create it first. In that case `daemon serve` binds in a relocated sibling, `dot-agent-deck-{uid}.` plus 16 random hex digits, created at `0700`, and the connect side finds it by listing (issue #1173, `crate::endpoint_resolve::prepare_bind_endpoint`). The relocation is logged with `tracing::warn!` ("this deck's endpoints are in … instead of …"), which reaches a file only when `DOT_AGENT_DECK_LOG` is set for the daemon. `platform::paths::fallback_endpoint_dir` does not know about relocation and must not: it stays the pure answer for a host where the name is free.

The pre-#1121 spellings, `/tmp/dot-agent-deck-{uid}.sock` and `/tmp/dot-agent-deck-attach-{uid}.sock` (a literal `/tmp`, because that is what older builds wrote), are only read: a client that finds nothing at its primary endpoint looks there for a daemon from an older build. From issue #1211 until issue #1213 the daemon also bound them as best-effort aliases so an older client found a newer daemon; #1213 removed the aliases. `platform::paths::legacy_socket_path` carries the full reasoning.

## `config.toml` load and save

`DashboardConfig::load` (TUI and `config get`/`set`) falls back to defaults on a parse error and prints `Invalid config at …` to stderr. `config set` then calls `save`, which serialises the struct with `toml::to_string_pretty` and writes the whole file. Two consequences the user page states: comments and unknown keys do not survive a `config set`, and a `config set` against an unparseable file replaces it with defaults plus the one key set. `default_dir` is skipped when empty so an unrelated `config set` does not write `default_dir = ""`.

The daemon reads the same file with `DashboardConfig::load_bounded` (PRD #1223 audit A4) per `NewAgentOptions` request: `O_NONBLOCK` open, regular files only, at most 1 MiB (`MAX_DASHBOARD_CONFIG_BYTES`, the same cap as `MAX_PROJECT_CONFIG_BYTES`). Anything else yields defaults and a `warn!` that omits the TOML error's snippet. The daemon's single-agent `dispatch` reads `default_command` through `DashboardConfig::load` at fire time.

## `auto_config_prompt` and `config-gen-state.json` are kept but not read

`auto_config_prompt` is accepted by `config get`/`set` and serialised, but no code path reads it (`grep -rn auto_config_prompt src` finds only `config.rs`). It stays so that a `config.toml` that sets it still parses and a `config set auto_config_prompt …` still succeeds. `ConfigGenState` (`config-gen-state.json`) has no production caller either: since PRD #2119 the Generate dialog in both clients offers only **Yes** / **No**, so nothing writes the per-directory suppression any more, and the dialog's old `Disable: … auto_config_prompt false` hint is gone. The dialog opens only when the user asks for it (`g` / the footer's **Generate** in the TUI, the **Generate config** buttons or the `generate_config` voice command in the desktop app), so there is nothing for either setting to suppress. The New Agent form's `Tip: press g on dashboard to create a config` line (`src/ui.rs`, in the form renderer) is unreachable: it renders only when the form has no Mode row, and since PRD #127 M3.2 `NewPaneFormState::new` always sets `has_mode_field = true` (the `schedule` authoring option is always offered), while the schedule-locked form skips the tip branch. Removing the key, `ConfigGenState` and the tip is a separate change.

## Which process reads which variable

Environment variables are read by the process they are set in, and a daemon's environment is fixed when it starts. A lazily spawned daemon inherits the environment and working directory of the client that spawned it (the TUI, the desktop app, or a CLI verb), so a variable the daemon reads takes effect only after `dot-agent-deck daemon stop` and a relaunch from an environment that carries it. Inbox limits are read by the daemon; their current names, defaults and readers are in [Agent messaging](agent-messaging.md#environment-reference). The old delivery readiness, retry, no-event, draft-cap and seed-fallback settings are removed and warn at daemon startup when set. `DOT_AGENT_DECK_WAITING_NOTICE_DEBOUNCE_MS` still controls waiting-for-input notices, and since issue #2099 the stopped-on-an-error notices too (`0` turns both off).

The `[features] experimental` flag is read independently by the TUI and the daemon, each from the `.dot-agent-deck.toml` found by walking up from its own launch directory to the first regular file owned by the current uid (`config::resolve_project_dir`, issue #577), and re-read every ~2 s with a 200 ms settle. The desktop app does no walk: it reads `DOT_AGENT_DECK_EXPERIMENTAL`, else the file `DOT_AGENT_DECK_FEATURES_CONFIG` names, once at startup (`features::init_from_process_env`).

## Environment variables left out of the user docs

These exist in the source and are deliberately not documented for users, because they are test seams, developer switches or values the deck sets itself:

- Test and e2e seams: every `DOT_AGENT_DECK_TEST_*` variable, `DOT_AGENT_DECK_WORKER_RESPONSE_TIMEOUT_MS` (milliseconds override of `worker_response_timeout_minutes`), `DOT_AGENT_DECK_DAEMON_START_TIMEOUT_MS` (milliseconds, read only by an `e2e` build; widens, never narrows, the 15 s a client waits for a lazy-spawned daemon to bind — the e2e harness pins it load-scaled on every `TuiDeck`), `DOT_AGENT_DECK_EXIT_WHEN_ORPHANED`, `DOT_AGENT_DECK_EXIT_AFTER_HANDSHAKE`, `DOT_AGENT_DECK_BUILD_ID_OVERRIDE` (compiled out of release builds), `DOT_AGENT_DECK_WRAP_BIN`, `DOT_AGENT_DECK_AMBIENT_GIT_SANDBOX` / `DOT_AGENT_DECK_AMBIENT_GIT_CHILD`, `DOT_AGENT_DECK_KEYCHAIN_TEST`, and the `DAD_*` build and test variables.
- Developer switches: `DOT_AGENT_DECK_LOCK_DIR` (daemon lock-file root), `DOT_AGENT_DECK_DESKTOP_ALLOW_BUILD_MISMATCH` (the in-app **Connect anyway** is the user-facing equivalent).
- Set by the deck for its own children rather than by a user: `DOT_AGENT_DECK_PANE_ID`, `DOT_AGENT_DECK_AGENT_ID`, `DOT_AGENT_DECK_PANE_CAPABILITY`, `DOT_AGENT_DECK_VIA_DAEMON`. The user page names the first and third because their absence explains a refused `work-done`/`delegate`.

## `config set` on a file it cannot use (issue #2664)

Issue #2664 shortened the published page's account of a `config.toml` the deck cannot use, and split the environment variables onto their own page ([Environment Variables](../configuration-environment.md)). The cases the user page now summarises:

- **Wrong-type value.** A file that parses but gives a managed key a value of the wrong type is read as the defaults; `config set` then writes the defaults plus the key being set for the managed keys, keeping the rest of the file.
- **Dangling file link.** For a `config.toml` that is a link whose target is missing, `config get` prints the default value and exits `0`, so it does not show the doorbell setting the daemon uses (the daemon holds the doorbell off). `config set` keeps the link and writes a new file at its target with the defaults plus the key being set, or fails if the target's folder is gone too.
- **Dangling folder link.** For a config folder (`~/.config/dot-agent-deck`, or `~/.config` itself) that is a link whose target is missing, `config get` prints the default and `config set` fails without writing anything.
- **Unmounted drive.** The deck cannot tell a first run from a config folder that is a mount point whose drive is not mounted: both are present and empty, so the defaults apply and the doorbell is on.

## Detail cut from the user pages in the second trim (issue #2664)

- **The last command across decks.** When the TUI attaches to a deck that has no remembered last command yet, it hands that deck the command the TUI last started, from whichever deck, so a deck can start out offering a command first used on another. A daemon from before the deck remembered it has the desktop app fall back to the last command it started on that deck since the app opened, and the TUI to its copy in `session.toml`.
- **The doorbell for pre-release agents.** The doorbell and input-box check apply to every release of each agent, pre-release versions (`-beta.1`, `-alpha.1`) included.
- **`config set` and the Card actions editor** wait briefly for each other's saves through `.dot-agent-deck-config.lock` beside the file; a lock file that is not safe to use makes `config set` save nothing and name the file.
- **Generate config with a symlinked or unreadable project file.** A `.dot-agent-deck.toml` that is a symlink counts as existing: the agent edits the target and keeps the link, and refuses to write when the target is missing. When the deck cannot tell whether the file exists (a network drive that stopped answering), the control reads **Generate** and the dialog asks the agent to check and create or update it. Both clients notice the file appearing or going within a few seconds.
- **`DOT_AGENT_DECK_COORDINATION_RETENTION_DAYS`** also deletes an `orchestrator-context.md` left by an earlier version whatever its age, even with `0`; subdirectories and symlinks are left alone.
- **`DOT_AGENT_DECK_BIN`** applies only once the hooks were installed by a release that writes the variable into them, and does not change commands the deck writes for agents to run (the doorbell's `inbox fetch`, a task's `work-done`), which name the `dot-agent-deck` the daemon runs from. The OpenCode plugin and Pi extension honour it on Windows.

## Detail cut from the user page in the third trim (PRD #2662)

A third trim made room under the `llms-full.txt` cap for PRD #2662's pages. It took these points off [Environment Variables](../configuration-environment.md); they still describe the behaviour.

- A millisecond variable whose value does not parse is ignored with a warning, and its default is used; a valid value is taken without one.
- Where the per-pane agent socket's name would be too long for a socket, the agent socket is a short one in the user's per-user folder instead, or beside the deck's socket when that socket already lives there ([agent-control-plane.md](agent-control-plane.md) section 4).
- The deck tells a person's command from an agent's by which pane the connection comes from ([agent-control-plane.md](agent-control-plane.md) section 2).
- The stop question covers `daemon stop` from the current `dot-agent-deck` on a connection the deck identifies as coming from an agent's pane. An older binary's `daemon stop --force` and a `kill` go around it, and the connections the deck serves as the user (listed under [Set by the deck](../configuration-environment.md#set-by-the-deck)) are not asked.
- A spoken answer is refused when the question on screen changed in the pause before the words, while they were said, or while the deck worked out what was said, even when the same question opens again because an agent asked again. With two decks asking, answering the first by voice brings up the second's question, and an immediate answer to it is refused once. A question that pops up while voice is already listening, with none on screen before it, is answered normally, and a change of question holds back only the two spoken answers, not other spoken commands.
