# Experimental Flag

> **Developer / maintainer reference.** This page documents an internal development mechanism and is intentionally excluded from the published documentation site.

`dot-agent-deck` can hide in-flight, work-in-progress surfaces behind a single boolean feature flag named `experimental`. It is **off by default**, so a normal install does not show the surfaces gated behind it. Enable it only when you want to test a surface that is gated behind it.

## What the flag does

The flag is a **presentation switch**, not a behaviour switch. It controls only whether certain *new, user-visible surfaces* (a pane, field, command, tab, footer, or keybinding) are shown. The underlying code paths run regardless — the flag just decides whether you can see and reach the new surface.

A feature is gated by the flag only when a person has explicitly instructed it for that feature, and that instruction is recorded in its PRD, its issue or its PR ([CLAUDE.md rule 9](../../CLAUDE.md)). Without one, a new surface ships visible: an agent does not choose to gate a surface, and does not ask the flag question as a routine step. Surfaces that are not gated are always visible and are unaffected by this flag.

## How to enable it

There are two ways to turn it on. **The environment variable wins over the file** — if it is set, the file value for this field is ignored.

**1. Config file (`.dot-agent-deck.toml`)**

Add a `[features]` table to your project's `.dot-agent-deck.toml` — the deck finds it from anywhere inside the project, not only at the top (see [Which file is read](#which-file-is-read)):

```toml
[features]
experimental = true
```

Editing this file while the deck is running takes effect live — within a couple of seconds, no restart needed. Set it back to `false` (or remove the table) to hide the experimental surfaces again.

**2. Environment variable (`DOT_AGENT_DECK_EXPERIMENTAL`)**

```bash
DOT_AGENT_DECK_EXPERIMENTAL=1 dot-agent-deck
```

The value is case-insensitive: `1` or `true` enables the flag; any other value (or leaving it unset) disables it.

> **Environment overrides the file.** When `DOT_AGENT_DECK_EXPERIMENTAL` is set, it decides the flag's state and edits to `[features] experimental` in `.dot-agent-deck.toml` are ignored until you unset the variable. Set the variable to `1`/`true` to force the experimental surfaces on regardless of the file, or to `0`/`false` to force them off.

## Which file is read

The deck starts at its launch directory and **walks up to the nearest ancestor holding a `.dot-agent-deck.toml`**, and that directory is the project. So launching from `repo/src`, `repo/crates/app`, or any other directory inside the project finds `repo`'s flags — the flag depends on which *project* you are in, not on which of its directories you happened to be standing in. The nearest config wins, so a nested project (a crate with its own config, a worktree checked out inside a repo) overrides the one above it.

Before issue #577 there was no walk and no explicit directory at all: the loader reached for `std::env::current_dir()` itself, which made it the only config read in the deck keyed to the process's own working directory rather than to one it was handed. Launching one level down from the project root was enough to read a `.dot-agent-deck.toml` that is not there, and every experimental surface silently resolved off with no way to tell that apart from the feature having been removed.

Two limits are deliberate:

- **A candidate must be a regular file you own.** Walking upward means considering directories you did not name and may not own — `/tmp/project` sits under a world-writable `/tmp`, where any local user can create `/tmp/.dot-agent-deck.toml`. An ancestor config owned by anyone else is skipped and the walk continues past it. (On Windows there is no uid, and the walk climbs through your ACL-protected user profile before reaching an admin-writable `C:\`, so any regular file is accepted there; the divergence is recorded at the check itself.)
- **If nothing is found at or above the launch directory, that directory is the answer** — byte-identical to the pre-#577 path. A deck launched entirely outside any project reads exactly what it read before.

That last point is the **residual**: a deck launched somewhere with no project above it — `$HOME`, say — with its panes pointed into a project elsewhere still does not pick up that project's flags. The `[features]` table is one process-global toggle (see "One flag for everything" below), and some gated surfaces — the dashboard footer, for one — belong to no project at all, so there is no per-pane answer to give. For that case set **`DOT_AGENT_DECK_FEATURES_CONFIG`** to the full path of the `.dot-agent-deck.toml` to read: it names the file outright and wins over the walk (the `DOT_AGENT_DECK_EXPERIMENTAL` env var still wins over both, since it decides the value rather than the file). This is also how the test suite keeps the flag off the real working directory.

The startup log line names the file it read (below), so "which `.dot-agent-deck.toml` did this deck actually load?" is answerable from the log rather than by inference.

## Default and precedence

| Source | Value | Result |
|---|---|---|
| Nothing set | — | **Off** (default) |
| `[features] experimental = true` in `.dot-agent-deck.toml` | file | On |
| `DOT_AGENT_DECK_EXPERIMENTAL=1` (or `true`) | env | On — wins over the file |
| `DOT_AGENT_DECK_EXPERIMENTAL=0` (or `false`/other) | env | Off — wins over the file |

Both the TUI and the background daemon read the flag independently from the same `.dot-agent-deck.toml`, so the two stay consistent — the file is the contract. The desktop app is the exception: it reads its own environment and no project file — see [The desktop app](#the-desktop-app). On startup each process logs a single line — `experimental flag: ON (from /path/to/.dot-agent-deck.toml)` or the same with `OFF` — when file logging is enabled (`DOT_AGENT_DECK_LOG`). The path is the file the value came from, so a flag that resolves off because the wrong file was read is distinguishable from one that is simply set to false.

> **One flag for everything.** There is exactly one experimental toggle. If two unrelated experimental surfaces are in flight at once, they are shown or hidden together — there are no per-feature toggles.

## The desktop app

The desktop app reads the flag **from its own process environment only**, and differently from the TUI and the daemon:

- `DOT_AGENT_DECK_EXPERIMENTAL=1` (or `true`) turns it on, and wins, exactly as above.
- `DOT_AGENT_DECK_FEATURES_CONFIG=/full/path/to/.dot-agent-deck.toml` names one file whose `[features]` table is read, with the same guards as every other features read (a regular file, at most 64 KiB; a file that does not parse leaves the flag off).
- **There is no walk.** The app does not look for a `.dot-agent-deck.toml` in or above its working directory. That walk is a client-side project guess, which PRD #819 removed from the desktop and linkage-check rule 12 (`xtask/linkage-check/src/desktop_project_boundary.rs`) refuses in `desktop/src-tauri/src`: the project an agent runs in lives on the daemon's filesystem — another machine, for a remote deck — and an app launched from Finder or a desktop launcher has `/` as its working directory anyway. The entry point is `features::init_from_process_env`, which takes no directory.
- **It is read once, at startup.** The app resolves the flag when it starts and the window asks for its surfaces once, so there is no live reload: set or unset a variable, then restart the app. The startup log line names the file, or says no file variable was set.

The desktop shows the agent overview (with its full-window agent pane) and Settings, and the rail reads **Dashboard** and **Settings** with the flag on or off. With it on, the dashboard's view switch gains **Fleet** for a daemon that advertises `fleet-view`.

**Getting a variable to a packaged app.** A GUI app does not inherit your shell's environment, so exporting the variable in a terminal and then double-clicking the app does nothing. Two routes; **neither was verified on macOS for this change** — they are the platform's documented mechanisms, not something this repository tests:

- **macOS:** `launchctl setenv DOT_AGENT_DECK_EXPERIMENTAL 1`, then quit and relaunch the app. The setting lasts until you log out or `launchctl unsetenv DOT_AGENT_DECK_EXPERIMENTAL`.
- **Any platform, from a terminal:** run the app's own executable with the variable set, for example `DOT_AGENT_DECK_EXPERIMENTAL=1 "/Applications/Agent Deck.app/Contents/MacOS/<executable>"` on macOS (the bundle's executable name is whatever `Contents/MacOS/` holds), or the installed binary on Linux. A development build started with `pnpm tauri dev` inherits the shell it was started from, so the variable can simply be exported there.

The fixture preview (`pnpm dev`, and the vitest and Playwright suites) has no process environment to read: it shows the gated surfaces when the URL carries `?experimental=1` (or `true`), for example `http://localhost:1420/?fixture=1&experimental=1`.

## Why surfaces are gated

This lets work-in-progress code merge to `main` without exposing unfinished UI during normal use. Each gated surface is wired behind a small wrapper function so that, once the feature is finished ("graduates"), the gating is removed mechanically and the surface becomes visible to everyone. Until then, it stays behind `experimental`.

## Gating a surface

This is the procedure behind CLAUDE.md rule 9, for a surface a person has asked to gate. Without that recorded request, ship the surface visible.

1. **Add one wrapper function per feature** in `src/features.rs`, e.g. `pub fn show_<feature>() -> bool { experimental_enabled() }`, and write every call site as `if features::show_<feature>() { … }`, so that `grep show_<feature>` finds them all when the feature graduates.
2. **Gate only at the user-visible seam**, which is rendering and input binding. Do not scatter `experimental_enabled()` through implementation code, and never branch business logic, daemon protocols or hook handling on the flag.
3. **Record the flag and who asked for it** in the PRD's issue body, in the changelog fragment, and in [Currently gated](#currently-gated) below.
4. **When it ships, file a `graduate-<feature>` issue with the `graduation` label.** `.github/workflows/stale.yml` exempts that label; without it the stale bot closes the issue after 67 quiet days while the gate is still in the code (issue #2508). Closing the issue requires deleting the wrapper, inlining the `true` branches, and removing the flag's notes from the docs and the changelog.

## Currently gated

| Wrapper (in `src/features.rs`) | Surface | PRD | Graduation |
|---|---|---|---|
| `show_experimental_footer()` | The experimental dashboard footer | #139 | — |
| `show_desktop_fleet_view()` | The desktop Dashboard's **Fleet** mode (PRD #2557): the second segment of the **Table \| Fleet** switch, which shows only with it, and what it draws, the dispatcher's composed view with the deck's line, **Refresh** and the list of agents with no dispatcher. Gated at the maintainer's explicit request, recorded in PRD #2557's header and its [2026-11-28 decision](https://github.com/vfarcic/dot-agent-deck/issues/2557#issuecomment-7236511667). The daemon's fleet-view requests and data, the `fleet catalog` and `fleet send` commands and the dispatcher seed's one line are **not** gated: they are offered by every daemon that advertises the `fleet-view` capability. User page: [`docs/fleet-view.md`](../fleet-view.md) | #2557 | `graduate-fleet-view`, owed at ship time. Graduation removes the flag; the agent cards that decision removed with it went earlier, in issue #3013 |

> **The `show_desktop_fleet_view` wrapper reaches the webview as a DTO field.** The desktop crate's `desktop_features` command returns it as `DesktopFeatures` (`showFleetView`); the webview reads it once into `DeckRuntimeState.desktopFeatures`, and every TypeScript gate reads `desktopFeaturesOf(runtime).show<Surface>`, so `grep -rn 'show_desktop_fleet_view\|showFleetView' desktop/` finds every site of one surface. A missing or refused answer reads as all hidden.

## Graduated

| Surface | PRD | Graduated |
|---|---|---|
| The new-pane `dispatcher` Mode-cycler option (PRD #220) — its `show_dispatcher()` wrapper is deleted and the branch inlined to `true`. The `dispatch` CLI verb and its daemon handler were never gated. Documented for users at [`docs/dispatcher-mode.md`](../dispatcher-mode.md). | #220 | in #220's own PR, before shipping |
| The `schedule: issues` authoring option (PRD #120): the TUI's New Agent Mode-cycler option and the desktop's **New agent** chip. The `show_issue_dispatch_authoring()` wrapper was deleted and its branch inlined to `true`; the maintainer graduated it on 2026-11-25 without the issue's dogfood checklist. Issue #222 then removed scheduled issue dispatch entirely, option and chip included, and with it `NewAgentOptions.experimental`, which the daemon had kept sending only because a desktop build from before the graduation showed the chip when it read `true`. Nothing behind the flag is left from it. | #120 | issue #193; removed by issue #222 |

## Removed instead of graduated

A gated surface can also leave the flag by being deleted, when it turns out not to be worth shipping. Its wrapper and DTO field go the same way as a graduation's.

| Surface | PRD | Removed |
|---|---|---|
| The desktop app's Prompts library (issue #1198): a list of saved task texts whose one consumer was the Orchestrations editor's **Insert saved prompt**, which filled that editor's **Task prompt** field. Both went, with the `show_desktop_prompts()` wrapper, the `showPrompts` field and the daemon-side library issue #824 had added on `main` before any release shipped it: the library duplicated agents' own skills, and typing the task into the orchestrator's pane gives the same result as the field. | #1310 | issue #1310 |
| The desktop app's Daemons screen (issue #1308), its Projects panel (issue #1309), its Orchestrations editor (issue #1311) and its Agent Profiles form (issue #1312), all added by PRD #1198 behind `show_desktop_deck()`, `show_desktop_projects()`, `show_desktop_orchestrations()` and `show_desktop_agent_profiles()`. The Daemons screen was the multi-pane terminal deck: its tile grid, events drawer, command palette (`Ctrl+K`), shortcut sheet (`?`), run graph with its **Edit loop** door, the empty deck's **Configure agents**, the handoff rail, the rail's Daemons and Keyboard shortcuts entries, the dashboard's **Open daemons** buttons and the `openDaemons` connection remedy, and the agent tile's rename pencil and inbox **Retry**/**Cancel** buttons. The three configuration panels listed a daemon's projects, edited an orchestration's roles and saved per-agent commands into an orchestration; with them went `lib/roleCommands.ts` and the one-time migration that read the `dot-agent-deck.desktop.agent-profiles.v1` localStorage key, and the desktop crate's commands only those screens sent (`desktop_list_projects`, `desktop_inbox_action`, `desktop_project_role_commands_support`, `desktop_set_project_role_commands`, and `desktop_run_action`'s `rename_agent` and `activate_orchestration`). The four wrappers and the `showDeck`, `showProjects`, `showOrchestrations` and `showAgentProfiles` fields went too. The daemon keeps `ListProjects`, `SetProjectRoleCommands` and their capabilities, now with no desktop sender, so the wire did not change; `InboxRetry`, `InboxCancel` and `SetAgentLabel` stay for the TUI, where renaming and Retry/Cancel remain. The maintainer decided on 2026-12-09 to remove all four, leaving the desktop app the Dashboard with an agent's pane over it and Settings, and the issues `graduate-desktop-deck`, `graduate-desktop-projects`, `graduate-desktop-workflows` and `graduate-desktop-agent-profiles` close by this removal rather than by a graduation. | #1198 | issues #1308, #1309, #1311, #1312 |
| The desktop agent screen's (tile and pane) **Diff**, **Checks**, **Delegations** and **Artifacts** tabs, hidden since issue #1400 behind `show_desktop_agent_details()` and the `showAgentDetails` field because a live daemon supplied nothing for Diff, Checks and Artifacts and only part of Delegations. The tabs, the wrapper, the field and the fixture data only they read went; the agent screen shows its terminal, with the flag on or off. The bridge still records hook events as evidence and hand-offs for the selected deck. The maintainer decided on 2026-12-09 ([#1399](https://github.com/vfarcic/dot-agent-deck/issues/1399#issuecomment-7560512565)) that an overview of what agents changed or delegated belongs in the Fleet view (#2737), not in tabs nothing fills. | #1400 | issue #1399 |
| The TUI's orchestration command-entry lock (PRD #393): the `Ctrl+E` toggle (and its `e` letter in command mode), the dropping of keystrokes aimed at a focused worker pane, the `Pane locked` / `Pane entry:` messages, and the steering of focus onto a worker waiting for input and back to the orchestrator, which ran only while the lock was engaged. All went with the `show_command_entry_lock()` wrapper, the `toggle_orchestration_lock` keybinding action (now listed in `REMOVED_ACTIONS`, so a config that still sets it loads with a warning) and the tests that covered them. The maintainer decided on 2026-11-30, after daily use with the flag on, that the lock was not useful: a user who does not want to type into an agent can simply not type, and the lock made that confusing and cost extra keys. The steering went with it rather than being split out. The desktop app never had either behaviour. | #393 | issue #445 |
