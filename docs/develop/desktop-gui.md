# The desktop app

The DOT Deck desktop app lives in `desktop/`: a Tauri 2 window over a React, xterm.js and Vite frontend, with a Rust crate in `desktop/src-tauri` that is a member of the Cargo workspace. It is a second client of the daemon beside the TUI, and one window can observe several daemons at once. This page covers setting it up and running it in development. Its other subjects have pages of their own.

| What you are doing | Page |
|---|---|
| Setting up, running the fixture preview or the live app, rebuilding the daemon while the app runs, choosing which checks to run | this page |
| Changing the handshake, a refusal's wording, Connect anyway, Upgrade, Replace daemon or Stop daemon | [desktop-gui-connection.md](desktop-gui-connection.md) |
| Changing how a remote daemon is stored, reached over `ssh`, trusted or tested | [desktop-gui-remote-decks.md](desktop-gui-remote-decks.md) |
| Changing the Dashboard, or anything that must hold for several daemons at once | [desktop-gui-fleet.md](desktop-gui-fleet.md) |
| Changing an agent's pane, attaching terminals, or the size of an agent's PTY | [desktop-gui-agent-pane.md](desktop-gui-agent-pane.md) |
| Changing keys, copying or pasting in an agent's terminal | [desktop-gui-terminal-keys.md](desktop-gui-terminal-keys.md) |
| Changing the native view that holds an agent's page with scripts | [agent-page.md](agent-page.md) |
| Changing the New agent dialog or how an orchestration is launched | [desktop-gui-new-agent.md](desktop-gui-new-agent.md) |
| Adding or changing a setting | [desktop-gui-settings.md](desktop-gui-settings.md) |
| Changing colours, type sizes or the zoom | [desktop-gui-appearance.md](desktop-gui-appearance.md) |
| Deciding whether a value belongs to the daemon or to the app, adding a webview storage key, adding a Tauri command or a webview | [desktop-gui-ownership.md](desktop-gui-ownership.md) |
| Writing or debugging a Playwright spec | [desktop-gui-browser-tier.md](desktop-gui-browser-tier.md) |
| Writing or debugging a test of the real window | [desktop-gui-driver-tier.md](desktop-gui-driver-tier.md) |
| Checking by hand what no automated tier reaches | [desktop-gui-manual-checks.md](desktop-gui-manual-checks.md) |
| Bundling the app, or changing the release jobs that publish it | [desktop-gui-packaging.md](desktop-gui-packaging.md) |

The **Brief** tab of an agent's pane is in [fleet-view.md](fleet-view.md), and what the two clients must share is in [tui-desktop-parity.md](tui-desktop-parity.md).

## Prerequisites

- Enter `devbox shell`, which provides the pinned toolchain: Rust with `cargo-nextest`, Clippy and rustfmt, Node.js 26, and pnpm. Without Devbox, provide the versions in `devbox.json` yourself, and Rust at the version in `rust-official/flake.nix`.
- The frontend needs Node.js `^22.22.2 || ^24.15.0 || >=26.0.0`. `desktop/package.json` declares that range in `engines`, and pnpm does not enforce it, so an older Node is not refused. The range is that of the strictest package in the lockfile (`jsdom`): when a dependency moves its `engines`, update the field and this line. CI, the release and Devbox run Node 26, so the 22 and 24 lines are what the dependencies promise and are not tested here.
- On macOS, install the [Tauri 2 system prerequisites](https://v2.tauri.app/start/prerequisites/), which include the Xcode command-line tools. On Linux, see [Linux system libraries](#linux-system-libraries).
- Install the JavaScript dependencies once with `pnpm install` in `desktop/`. `task run-desktop` and `task run-all` do it on every start ([local-run.md](local-run.md)).

**Devbox's Node is a nixpkgs flake reference** (`github:NixOS/nixpkgs/nixos-26.05#nodejs_26`), so Renovate cannot bump it and the exact version is only in `devbox.lock`. It moves when someone runs `devbox update`. When CI and the release move to a new Node major, change the attribute in `devbox.json` by hand as well, so that a `devbox shell` stays on the major CI runs. Why the entry carries `disable_plugin: true` is in [devbox-concurrency.md](devbox-concurrency.md).

### Linux system libraries

This applies even if you never open the app. `desktop/src-tauri` is a workspace member, so `cargo clippy --workspace …` and `cargo test-fast` build it. Without GTK 3, WebKitGTK and glib, the first fails with `The system library 'glib-2.0' required by crate 'glib-sys' was not found` and the second with `libgdk-3.so.0: cannot open shared object file`.

**In a `devbox shell` there is nothing to install.** `devbox.json` has a `path:tauri-deps#tauri-deps` entry, and `tauri-deps/flake.nix` builds the pkg-config closure of the libraries CI installs with apt.

**Outside Devbox, on a distribution toolchain, use apt.** This is the set CI installs:

```sh
sudo apt-get install -y libwebkit2gtk-4.1-dev libgtk-3-dev \
  libayatana-appindicator3-dev librsvg2-dev libxdo-dev
```

**Do not mix the two.** Inside a `devbox shell`, two workarounds look right and are not:

- `apt-get install` there does not help. The shell runs under Nix's glibc, which has no loader cache (`ldconfig -p` lists nothing), so libraries under `/usr/lib` stay invisible to the dynamic linker: the build can succeed and the test binary still dies at `libgdk-3.so.0`.
- `export LD_LIBRARY_PATH=/usr/lib/x86_64-linux-gnu` makes the Rust gates pass and breaks Nix's `node` with `undefined symbol: uv_tcp_keepalive_ex`, so `pnpm install`, `pnpm build` and `pnpm test` stop working.

If you change `tauri-deps/flake.nix`, keep `LD_LIBRARY_PATH` unset. Each `.pc` file names absolute `/nix/store` paths, and Nix's `ld` wrapper turns every `-L` under the store into a matching `-rpath`, so a test binary finds its libraries through its own RUNPATH and `node` is not affected. When you debug how pkg-config resolves a module, ignore the `env` block of `devbox.json`: `pkg-config` on `PATH` is Nix's wrapper, which replaces the caller's `PKG_CONFIG_PATH` with `PKG_CONFIG_PATH_FOR_TARGET`.

### The stale-environment trap, and the check that catches it

**Symptom:** `cargo clippy` passes and `cargo test-fast` dies before its first test with `libgdk-3.so.0: cannot open shared object file`, inside a devbox shell.

**Cause:** `devbox run` reuses an inherited devbox environment (`DEVBOX_PATH_STACK` is set), and then neither installs the profile again nor applies the `env` block again. A shell entered before `devbox.json` last changed therefore has no `tauri-deps`, and each nested `devbox run` inherits that. Agents started by an orchestration run inside a devbox shell, so this is the usual case for them. The host's `pkgconf` answers instead, so the compile links, but Nix's `ld` wrapper adds no RUNPATH for a path outside `/nix/store`.

**Check:** `scripts/devbox-check-gtk.sh` asserts that the `libdir` of each module resolves under `/nix/store`, and prints the remedy. Do not weaken it to a presence check: the host's libraries pass one. CI's `devbox` job runs it through `scripts/devbox-smoke.sh`, and `xtask/linkage-check/src/devbox_gtk_origin.rs` tests the script in the fast tier.

**Remedy:** leave each nested devbox shell until `DEVBOX_PATH_STACK` is unset, run `devbox install`, and enter the shell again.

## Fixture preview

The fixture preview is the web frontend alone, in a browser, over invented data. It reaches no daemon, runs no agent and changes no project file, so it proves nothing about a daemon, a PTY or an agent.

```sh
cd desktop
pnpm dev
```

Open `http://localhost:1420/`. A plain browser gets fixture data, and `?fixture=1` asks for it by name. These parameters choose what it plays:

| Parameter | Effect |
|---|---|
| `state=<name>` | The scenario. `FIXTURE_STATES` in `desktop/src/lib/bridge.ts` lists the accepted names, and an unknown one plays `connected`. The ones for the Dashboard's states are in [desktop-gui-fleet.md](desktop-gui-fleet.md#the-connection-states). |
| `older=1`, or `older=<deck id>,…` | Plays each deck, or the named ones, as a daemon too old for the New agent dialog. |
| `nonunix=1`, or `nonunix=<deck id>,…` | Plays each deck, or the named ones, as a Windows daemon from before PRD #2828, which refuses an orchestration launch. |
| `experimental=1` | Nothing today, because the app has no surface behind the `experimental` flag. The live app reads the flag from its own environment ([experimental-flag.md](experimental-flag.md#the-desktop-app)). |

For example, `http://localhost:1420/?fixture=1&state=fleet&older=dev%40build-box` plays a fleet whose remote deck is old.

## Live Tauri preview

**To keep the app away from your everyday daemon, use `task run-desktop`**, which runs it against an isolated sandbox daemon with its own `desktop.toml`, or `task run-all`, which adds a TUI on the same daemon. [local-run.md](local-run.md) says what they isolate and how to stop them.

To run it directly, start it from `desktop/` inside a `devbox shell`:

```sh
pnpm tauri dev
```

The `pretauri` script builds the matching `target/debug/dot-agent-deck` first. The window probes the daemon's socket when it opens, and when no daemon answers there, the Dashboard offers **Start daemon**. The Rust side looks for the binary to start in `DOT_AGENT_DECK_BINARY`, then beside the app's own executable, then on `PATH`; the webview cannot supply a path. You can also run `cargo run --locked --bin dot-agent-deck -- daemon serve` in another terminal.

The app does not need a daemon from the same build. It connects when the two builds agree on the protocol and on the declared contract breaks ([how it decides](desktop-gui-connection.md#compatibility-is-classified-from-the-contract-not-from-a-git-tag-801)). If another build's daemon owns the socket, do not stop it until you know that ending its agents is safe.

### Running it beside the installed app

A development build (`tauri dev`, or a plain `cargo build`) takes no part in the single-instance check (`desktop/src-tauri/src/single_instance.rs`), so it opens its own window beside the installed app and beside `tauri dev` in another worktree. `tauri build --debug` does take part: started while the installed app runs, it brings that app forward and exits.

### Rebuilding the daemon mid-session

This is the detail behind CLAUDE.md rule 15. An ordinary commit needs no daemon rebuild: the app compares the two builds' declared contract breaks and not their build stamps. Two kinds of commit do need one: a commit that **appends a `CONTRACT_BREAKS` entry**, after which the rebuilt app refuses the old daemon, and a commit that **changes daemon behaviour you want to exercise**.

1. From the repository root, run `cargo build --locked --bin dot-agent-deck`, or `(cd desktop && pnpm daemon:sync)`, which also finds a `cargo` that is not on `PATH`.
2. If a daemon is running, run `./target/debug/dot-agent-deck daemon stop`.
3. Press **Start daemon** or **Reconnect** in the app, whichever it offers.

**Replace daemon** does not work in development, because it starts the bundled sidecar, which only a packaged app has. The `pretauri` hook rebuilds the daemon when the app is launched and not when you commit while it runs.

**An agent in a deck pane does not stop the deck it runs in on its own say.** Its `daemon stop` is refused until the person answers the deck's one-time "Let agents stop the deck?" question with **Let agents stop the deck**, so ask the person to stop or replace it, or rely on a consent they already gave ([agent-control-plane.md](agent-control-plane.md)).

**When `daemon stop` refuses because the daemon holds orchestration roles, do not go around it.** It refuses while a role has a live agent that would not come back with its conversation (a daemon from before Stage 4 of PRD #1790 refuses for any live role; see [agent-restore.md](agent-restore.md#teams-stage-4)). The role maps live only in the daemon's memory. `--force` deletes them, and an agent that survives the restart keeps posting events and looks healthy on its card, but can never delegate again. A `pkill` never reaches the refusal: a signal gets a graceful shutdown that stops every managed agent, and the TUI's `Stop` behaves the same ([daemon-teardown-paths.md](daemon-teardown-paths.md)). Run orchestrations against another daemon than the one you rebuild, so that a rebuild is never also a decision about somebody's run.

### Keep agents out of the GUI's worktree

This is the detail behind CLAUDE.md rule 16. `tauri dev` and vite watch the tree they run from. An agent that edits files there reloads the webview on each save, which looks like the app quitting and reopening, destroys the terminal panes and detaches their PTYs. [local-run.md](local-run.md#do-not-run-it-from-a-worktree-agents-are-editing-claudemd-rule-16) shows what the watcher logs. Give agents a separate worktree at a disk-backed sibling path, `../<repo>-<suffix>` (CLAUDE.md rule 14), and bring their work back through its branch.

## Verification commands

`cargo xtask affected-checks --run` picks the Rust gates (CLAUDE.md rule 2). The desktop's own tiers are separate, and each answers questions the one below it cannot:

| Tier | Command | What it can answer |
|---|---|---|
| Unit | `pnpm test` in `desktop/` | What React renders into the DOM, under jsdom. jsdom computes no layout, matches no `:hover` or media query, and does not implement `inert`. |
| Browser | `pnpm test:browser` in `desktop/` | Layout, painted colour, real events, tab order and storage, in Chromium and WebKit, over fixture data. [How to run it](desktop-gui-browser-tier.md). |
| Driver | `sh ./scripts/driver-test.sh` in `desktop/` | The real window over real IPC, a real daemon and a real PTY, on Linux. [How to run it](desktop-gui-driver-tier.md). |
| Rust crate | `cargo test --locked -p dot-agent-deck-desktop` | The bridge, the settings store and the handshake, against scripted and real daemons. |
| By hand | [desktop-gui-manual-checks.md](desktop-gui-manual-checks.md) | macOS's WebKit, a real agent, a second machine, and what another client on the same agent sees. |

Neither Vite nor Playwright nor `node --test` type-checks: `pnpm build` runs `tsc` over the app, `pnpm test:browser:types` over the browser specs and `pnpm test:driver:types` over the driver scenarios. When a desktop change touches a PTY or a real-agent path, also run the covering e2e tests by filter (CLAUDE.md rule 5).

In CI, `desktop-web`, `desktop-browser` and `desktop-driver` run on each pull request that touches the app, on `ubuntu-latest`. They are advisory: the checks a merge requires are listed in [governance.md](governance.md). A guard that must hold for every merge therefore belongs in a Rust test, which the required `build` job runs, and several of the desktop's guards live in `xtask/linkage-check` for that reason.
