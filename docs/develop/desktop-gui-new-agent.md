# The desktop app: starting and closing agents

Read this before you change the New agent dialog, what it asks a daemon, or how the app closes agents and orchestrations. The dialog is the desktop's version of the TUI's `Ctrl+n` form, so a change to one covers the other ([tui-desktop-parity.md](tui-desktop-parity.md)).

The dialog is `desktop/src/components/NewAgentDialog.tsx`, its rules are functions in `desktop/src/lib/newAgent.ts`, and the backend is in `desktop/src-tauri/src/lib.rs`.

## The dialog

It is one surface with the fields in the order daemon, directory, mode, name, command. Each choice resets only what depends on it.

| Field | What it asks the daemon | Capability |
|---|---|---|
| **Daemon** | nothing. It lists the decks that can start an agent and leaves out the others. The only one there is, or the one the dialog was opened for, is chosen for you. | |
| **Directory** | `ListDirectories` ([directory-listing-verb.md](directory-listing-verb.md)) | `list-directories`, and `list-directories-options` for links, **Show hidden** and searching past the listing's limit |
| **Mode, Name, Command** | `NewAgentOptions` for defaults and authoring modes, and `ResolveProject` for orchestrations | `new-agent-options`, `authoring-kind`, the project verbs and `prepared-role-command` |

- **The deck resolves each path.** Send a path the way the deck returned it, and do not build or normalise one in the client. The deck compares its canonical spelling, and an orchestration without a name in the config is named after the last part of that path, so another spelling of the directory can name another orchestration.
- **Each request carries the `deckId` chosen in the dialog**, resolved once with `DeckScope::resolve(Some(deck_id))` before the first await. Do not read the selection, which means the local deck under **All daemons**. An id the app no longer observes is refused and starts nothing.
- **A missing capability removes a part of the form and gives the reason.** It does not fail the dialog. A deck without `list-directories` cannot be chosen, because there is no field to type a path into.
- **Closing keeps the form as a draft**, and **Discard** throws it away. The draft stores choices and not the deck's answers, which are asked again (`desktop/src/lib/newAgentDraft.ts`).
- `Ctrl+N` and `Cmd+N` both open it, on every platform.
- Options are asked for before the first listing, so the browser opens at the deck's `default_dir`. That key is in the deck host's `config.toml` and not in `desktop.toml`, which holds no free text. A value the deck cannot use is left out of the reply instead of failing it.

## What Start sends

- **An agent:** `StartAgent`. An empty command means the deck's default shell.
- **An authoring agent** (schedule, dispatcher): the same with `authoring_kind`. The deck writes the prompt, from `src/authoring_seeds.rs`, as it does for the TUI.
- **An orchestration:** `PrepareOrchestration` with an empty task, then `StartPreparedAgent` for each role with `use_configured_command`. The deck starts each role with the command in its own project config. The desktop does not send a role's command. When a role fails to start, the ones already started are stopped in reverse order.

A deck that asks for the project's config to be trusted first gets the review dialog ([project-trust.md](project-trust.md)).

**Two orchestrations with one name in a project cannot be started**, in the dialog or in `start_orchestration_action`. The daemon refuses the name too, as `ambiguous-orchestration`, when more than one of them has roles (`find_orchestration` in `src/project_resolve.rs`). Keep both checks: the config can change after the app's check, and a daemon from before issue #1233 starts the first match.

### Deadlines, and what a failure means

Each call has a limit of `DECK_REPLY_TIMEOUT` (15 s), so the dialog cannot wait for ever, and it cannot be closed while a start is in flight. The rest follows from one question: may the deck still act after the client gives up?

- **Preparing** is limited only on a deck that advertises `prepare-deadline`. Such a deck withdraws the preparation itself after 10 s (`project_resolve::PREPARE_DEADLINE`). An older deck could still publish its context file after the client had given up, over the one a retry wrote, so the client waits.
- **A role start that timed out or lost its connection is unknown, and not failed.** The app looks for the role and stops it, and reports it as unconfirmed when it finds nothing. Only a refusal from the deck, or a request that was not sent, means that nothing started.
- **A stop that was not confirmed is named to the user.** The action rejects with `{ message, unconfirmedStops }` (`LaunchCleanupError`), and the names are shown as a list of their own, because a long error sentence is cut. Keep the message and the names in one value, so that a later failure cannot inherit an earlier one's names.

**After Start, the app waits for the deck's snapshot to list the agent** before it opens the pane, because a pane whose agent is not listed closes itself. It waits up to `NEW_AGENT_APPEAR_TIMEOUT_MS` (12 s) and then says that the agent was started and has not appeared.

A prepared start also checks that the project directory is still the one that was prepared. The reasoning is in `src/enter_verified.rs` and on `VerifiedProjectDir` in `src/project_resolve.rs`.

### What a refused project path says

`src/project_resolve.rs` says why a project was refused only for a directory the daemon already knows, meaning one with something live in it. For another path the answer is the stable code `unresolved` with one fixed sentence, and the detail goes to the daemon's log, because a config error quotes the line of the file it is about. Recognise the refusal by its code and not by its words. The timing of the two is not claimed to be the same. Do not add a fallback that resolves a project in the client when the daemon is local ([why](desktop-gui-ownership.md#the-app-resolves-no-project)).

## Closing agents

**Close** on a row stops one agent, and **Close** on an orchestration's card stops each role, at the same time (`stop_roles_concurrently`), so that one stuck stop costs one deadline. Both go to the deck in the request and not to the selected one. A role whose stop was refused or not answered is named, as above. For a dispatched worktree, the dialog offers to keep it when the deck can (`desktop/src/lib/worktreeClose.ts`).

## The last command

The deck keeps the last command, in `last-command.toml` in its state directory, so both clients offer the same one and it survives a restart. **Do not store it in `desktop.toml`**: a command line is where people put credentials, and one deck's command means nothing on another.

- Only a start that a person submitted from the form records it (`remember_command`), and only once the deck accepted it. Orchestration roles, scheduled runs and `dispatch` do not.
- With a deck that lacks `last-command`, the desktop keeps the value in memory until it quits, and the TUI in `session.toml`. The TUI also offers its value to a deck that has none (`SeedLastCommand`), which does not replace a newer one.
- Two daemons with one state directory overwrite each other's value. Give each its own `DOT_AGENT_DECK_STATE_DIR`.

## Tests

`NewAgentDialog.test.tsx` and `newAgent.test.ts` cover the form, and `desktop/e2e/new-agent.spec.ts` the flow over the fixture, with older decks through `?older=`. Tests in the desktop crate run the backend against real daemons with **All daemons** selected. The daemon's half is `newagent/*` and `project/launch/*` in [`tests/CATALOG.md`](../../tests/CATALOG.md). `newagent/live/001` starts a real agent: run `cargo test-e2e-live newagent_live_001` yourself. `terminal_001` in the [driver tier](desktop-gui-driver-tier.md) starts a shell from the real window. An orchestration, a remote deck and macOS need [the manual check](desktop-gui-manual-checks.md#the-new-agent-flow-on-a-local-deck-and-a-remote-one).
