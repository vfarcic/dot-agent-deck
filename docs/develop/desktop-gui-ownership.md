# The desktop app: what it owns, and its boundaries

Read this before you add a value to the snapshot, a setting, a webview storage key, a read of the client's filesystem, a Tauri command or a webview.

## The rule

**The daemon supplies what describes the work, the project or the machine the agents run on, wherever that daemon runs. The app owns its own settings and purely presentational state.** When the daemon does not expose something the app needs, extend the daemon. "The app can compute it locally" is not an answer, because the app may be on another machine: a path, a home directory, a config file or a clock read here belongs to the wrong host.

A value is therefore one of these:

- **From the daemon**: it comes over the wire. Render it as the daemon reported it, and when it is absent show it as absent. Do not substitute a plausible value.
- **Owned by the app**: it describes this machine, this display or this installation, such as the appearance, the zoom, and which daemons to reach and how.
- **Derived by the app**: its own verdict on its own connection or request, such as `connection.status` or the result of **Test connection**.

`desktop/src-tauri/src/dto.rs` holds the snapshot and the other types that cross to the webview, and its field docs say where each value comes from. `desktop/src/lib/bridge.ts` mirrors them in camelCase. Some distinctions are easy to get wrong:

- `connection.deckId` is the key of a daemon and `connection.socketPath` is a label ([desktop-gui-fleet.md](desktop-gui-fleet.md#socketpath-is-a-label-deckid-is-the-key)).
- `agents[].cliName` comes from the daemon. Do not fall back to the app's own copy of the agent registry, because the two builds may differ.
- An agent whose daemon reports no live session has no active tool, activity time or prompt. That is a different statement from a quiet agent.
- `scheduleRevision` counts from 0 at each daemon start, so compare it only with earlier values from the same connection.
- The daemon sends instants (`lastActivityMs`, `spawnedAtMs`) and the webview owns the wording and the clock-skew rule.
- `map_tab` binds each field of `TabMembership` by name, so that a new field there is a compile error at this seam.

## The app resolves no project

The app reads no project config, and it does not work out a project from its own environment or working directory. It sends back only a path that a daemon supplied or the user chose from that daemon's listing. Nothing on the app's side remembers a project as an authority: a convenience may prefill a field that the daemon still resolves. PRD [#819](https://github.com/vfarcic/dot-agent-deck/issues/819) removed the app's own guess, because against a remote daemon it named a directory on the wrong machine.

The app does read and write files of its own installation: its settings and the shared deck list, the record files both clients share (what's new, the startup notice, the star reminder), the binaries it starts or upgrades, and the sign-in an older version left behind.

### The tripwire on that invariant, and what it cannot do

Rule 12 of `cargo xtask linkage-check` ([`desktop_project_boundary.rs`](../../xtask/linkage-check/src/desktop_project_boundary.rs)) parses the production sources of `desktop/src-tauri/src/` and fails on:

| Finding | What trips it |
|---|---|
| `root-module` | A root-crate module that is not on `ALLOWED_ROOT_MODULES`. Adding one means arguing, in its comment, that it resolves no project. |
| `forbidden-symbol` | `project_config`, `orchestrator_context`, `load_project_config` or `prepare_orchestrator_prompt` in a path, an alias or a grouped import. |
| `project-state-literal` | A string that contains `.dot-agent-deck.toml` or `orchestrator-context.md`, inside a macro too. |
| `cwd-fallback` | `std::env::current_dir`. |

**It is a regression tripwire. It is not enforcement and not a security boundary**, so do not describe it as either. The desktop crate depends on the whole root crate, so each `pub` item there stays callable. It cannot see a root-crate wrapper with an innocent name that reads project state (`a_root_crate_wrapper_with_an_innocuous_name_is_not_caught` pins that gap), a macro that generates a forbidden path, a new method on a module that is already allowed, a trait method, or `std::fs` on a path it has no literal for. Only a separate protocol crate would give compiler-enforced reachability.

Its `PENDING_M6` allowlist is empty and should stay that way: an entry excuses a client-side project read instead of fixing it.

## Every webview storage key, classified (issue #824)

A setting that describes this app belongs in `desktop.toml` ([desktop-gui-settings.md](desktop-gui-settings.md)). A value that describes the work, the project or the machine the agents run on belongs to the daemon, and moving it to `desktop.toml` would leave it on the wrong side. The webview's own storage is for a view choice of this display or this window.

`PINNED_STORAGE_KEYS` in `xtask/linkage-check/src/desktop_settings_secrets.rs` pins the set, so a new key is a deliberate edit in a required check. Use the key through a named constant with `localStorage.getItem`, `setItem` or `removeItem`: an alias of `localStorage`, an inline key and a computed key are refused. Accesses to `sessionStorage` are not scanned, although a key's literal is pinned.

| Key | Storage | What it holds |
|---|---|---|
| `dot-agent-deck.desktop.overview-columns.v1` | `localStorage`, per mode | The Dashboard's columns on this display. |
| `dot-agent-deck.desktop.deck-order.v1` | `localStorage`, per mode | The order of the daemons' sections, as `deck-…` tokens. It is not capped, and nothing is evicted, because the webview cannot tell a removed daemon from one that a one-daemon selection hides or that has not reported yet. Each eviction rule that was tried lost a configured daemon's place. |
| `dot-agent-deck.desktop.dashboard-filter.v1` | `sessionStorage`, per mode | The Dashboard's filter, for this window's session. |
| `dot-agent-deck.overview.mode` | `localStorage` | Retired. It held the Table or Fleet choice that PRD #3014 removed. Nothing writes it, and the Dashboard deletes it when it opens. |
| `dot-agent-deck.add-deck.agent` | `localStorage` | The agent last chosen in **Add a deck**. |
| `dot-agent-deck.desktop-settings` | `localStorage` | The settings document as the fixture bridge stores it. The live bridge reads `desktop.toml` and does not read this key. |
| `dot-agent-deck.cards.open` | `localStorage` | Retired. Nothing writes it, and the Dashboard deletes it when it opens. |

"Per mode" means that the key goes through `modeScopedKey`, which appends `.fixture` or `.live`, so that a fixture visit cannot write what the live app reads. Do that for a new key unless you can say why sharing it is safe.

## Another webview could not call the app

The app has one webview. These keep a later one from calling it by accident, and tests in `desktop/src-tauri/src/webview_boundary_tests.rs` pin them:

- `capabilities/default.json` is scoped to the main **webview** by label (`"webviews": ["main"]`) and not to its window, and no capability is `remote`. A capability scoped to `windows: ["main"]` would grant its permissions to any webview added to that window.
- Each app command checks that its caller is the main webview (`ensure_main_webview`) as its first statement after any `use` items. `every_app_command_refuses_a_webview_other_than_main` scans `lib.rs` for a `#[tauri::command]` that does not.

**GitHub pages open in the user's browser, and not in the app.** An agent's pull request badge, and the issues, pull requests and CI pages that a Brief names, go through `openGithubPage` to `desktop_open_github_page`. `desktop/src-tauri/src/github_page.rs` accepts a github.com pull request, issue or commit page and refuses another address, then uses the platform opener, which honours `$BROWSER` as the TUI's `o` key does. `old_github_sign_in.rs` runs at each start to delete the sign-in that versions before issue [#3015](https://github.com/vfarcic/dot-agent-deck/issues/3015) kept. No automated test runs its macOS half against WebKit.
