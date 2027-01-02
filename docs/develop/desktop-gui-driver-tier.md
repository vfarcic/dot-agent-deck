# The desktop app: the driver tier

Read this before you write, run or debug a scenario in `desktop/driver`. The tier drives the **real Tauri window** over WebDriver against a **real daemon**, so it has the IPC, the `desktop://` event stream, the attach protocol and the PTY that [the browser tier](desktop-gui-browser-tier.md) lacks. Keep it narrow: a native window under xvfb is the most flake-prone tier, so a scenario belongs here only when no lower tier can answer its question.

`tauri-driver` launches `target/debug/dot-agent-deck-desktop` and proxies WebDriver commands to `WebKitWebDriver`. The client is `desktop/driver/webdriver.ts`, which speaks W3C WebDriver over `fetch` with no extra dependency. The runner is `node --test`.

## Running it

From `desktop/`, inside `devbox shell`:

```sh
cargo install tauri-driver --locked --version <TAURI_DRIVER_VERSION in ci.yml>   # once
sh ./scripts/driver-test.sh                                    # build the daemon and the app, then run
sh ./scripts/driver-test.sh --no-build                         # run what is already built
DAD_DRIVER_REPEAT=10 sh ./scripts/driver-test.sh --no-build    # flake check
DAD_DRIVER_TEST_PATTERN=terminal_002 sh ./scripts/driver-test.sh --no-build   # one scenario
pnpm test:driver:types                                         # type-check; the runner only strips types
```

A failing scenario keeps its sandbox and writes a screenshot, the page's text, each terminal's text and the logs under `desktop/driver-results/<scenario>/`.

The script's header says how it finds each tool and which `DAD_DRIVER_*` variable overrides it. It refuses a `tauri-driver` that is not the version `ci.yml` pins. In a devbox shell it also builds the EGL driver, `xclip` and `xdotool` from the pinned nixpkgs. Outside devbox, install with apt what the `desktop-driver` job installs, or run `scripts/box/bootstrap.sh --desktop`.

**The script does not find what `fleet_001` needs**: a system `sshd` (`openssh-server`, or `DAD_DRIVER_SSHD`) and `libnss_wrapper.so` (`libnss-wrapper`, or `DAD_DRIVER_NSS_WRAPPER`). Take the distribution's `libnss-wrapper`, because it is preloaded into the system `ssh` and a Nix one links another glibc. Without root, run `apt-get download libnss-wrapper`, unpack it with `dpkg-deb -x` into a directory of your own, and point `DAD_DRIVER_NSS_WRAPPER` at the library in it.

**The Rust gates replace the binary that `--no-build` runs.** They rebuild the desktop crate with plain `cargo`, and that binary loads the dev server's address instead of the embedded bundle. The harness refuses such a window and names the cause. After running the gates, run the script without `--no-build`.

`pull_request_001` is off unless you set `DAD_DRIVER_REAL_GITHUB=1`, because it uses the network and your own `gh` sign-in. `brief_016`, `brief_017` and `remote_windows_002` are off unless you set `DAD_DRIVER_REAL_CLAUDE=1` or `DOT_AGENT_DECK_REQUIRE_REAL_E2E=1`, because they run a real Claude agent on your own login. Run `brief_017` under `GSETTINGS_BACKEND=memory dbus-run-session -- sh ./scripts/driver-test.sh`: it turns accessibility on, and must not do so on your own desktop. CI leaves all four off.

## The scenarios

The comments beside each scenario record what it was measured against.

| Scenario | What it shows |
|---|---|
| `handshake_001` | A window opened with no daemon reports it disconnected, then connects by itself when one starts. It also deletes the GitHub sign-in that older versions kept. |
| `terminal_001` | **New agent** opens at the daemon's `default_dir` with its `default_command`, and a shell started there runs a typed command and prints its result. |
| `terminal_002` | A drag selects a row, the copy key puts it on the system clipboard and sends the agent nothing, and plain Ctrl+C still interrupts. |
| `terminal_003` | Quarantined (issue #3110). A drag that starts with the press that focuses the window keeps its selection while the window's focus claim resizes the agent. |
| `terminal_004` | A program that owns the mouse copies with OSC 52. |
| `terminal_005` | Shrinking the window, and one zoom step and back, change `stty size` inside the PTY, and the zoom key reaches the shell as nothing. |
| `fleet_001` | Two real daemons, one of them reached through the app's own `ssh` tunnel, stay apart although their agents share an id. Stopping one degrades that deck alone. |
| `add_deck_012_1` to `add_deck_012_5` | **Add a deck** starts an agent and opens its pane, or says why it could not. |
| `agent_page_001` | A page with scripts, in a native view over the app's own, sends a text the deck asks about and hears the answer. The display's own pointer and keys reach it at 100% and 150% zoom. Reloading the app ends the page's process. The scenario mounts the app's host component in the window itself, not through the Brief tab ([agent-page.md](agent-page.md)). |
| `agent_page_002` | Such a page neither covers the deck's question nor answers it, and its messages change nothing in the app. |
| `agent_page_003` | A shell agent's Brief with a form and a Mermaid diagram: what the user types survives a new version and a look at **Terminal**, and one press on Send delivers it once. |
| `agent_page_004` | The page in a Brief gives up the place that the app's own notice needs. |
| `agent_page_005` | In the smallest window, zoomed up to 300%, the page stays inside its Brief, or is hidden with the reason in its place. |
| `agent_page_006` | The first turn of the wheel scrolls a Brief whose page has no scripts, and a page with scripts in its own view. |
| `agent_page_007` | The rule by which `agent_page_005` tells a press beside the page from one on it. It opens no window. |
| `notification_001` | A click on a question's system notification gives the window the focus and opens the agent that asked. The notification server is a stand-in on a private session bus (`notification-server.ts`), which needs `dbus-daemon`. |
| `icons_001` | Zooming to 250% with the zoom keys enlarges the line icons without thickening their strokes. |
| `single_instance_001` | Starting the app a second time opens no window, exits, and gives the running app's window the focus. |
| `ports_001` | The two ports given to `tauri-driver` always differ. It opens no window. |
| `pull_request_001` | A real pull request badge opens the system browser. |
| `brief_016` | A real Haiku agent composes its Brief, acts on a press in the page, and marks **Terminal** when it needs a permission. |
| `brief_017` | A real Haiku agent writes a page with a form and a Mermaid diagram of its own, and acts on the answer the user confirms. |
| `remote_windows_002` | A real Haiku agent in a deck reached over `daemon proxy-stdio` answers a prompt typed in its terminal, and the pane shows it working and then idle. |
| `brief_credentials_001` to `brief_credentials_008` | A run that copied a login removes it afterwards and keeps it out of the evidence it saves. They open no window. |
| `teardown_001`, `teardown_002` | After a teardown step fails, the rest still run, so nothing the scenario started keeps the runner from ending; and a far deck closes while other programs on the machine have very long command lines. They open no window. |

## Writing a scenario

- **Each scenario has its own sandbox** (`withDeck` in `harness.ts`): its own `HOME`, sockets, state and config, with each inherited `DOT_AGENT_DECK_*` variable dropped, so that neither the window nor the daemon can find your real one. Teardown runs `daemon stop --force` under the sandbox's environment, then ends the harness's own child by pid. Do not tear down by process name.
- **The sandbox has no D-Bus session bus unless the scenario sets `sessionBus`.** The driver's build takes part in the single-instance check, so on your own bus its window would hand over to a DOT Deck you have open and exit. `sessionBus` starts a `dbus-daemon` for the sandbox alone. A scenario that reads the accessibility tree needs it too. Without a bus the window also does not wait for the desktop portal, which it asks for the colour theme as it opens and which can fail to answer under xvfb.
- **Wait on state, not on time.** `waitFor` polls until the condition holds, and `DAD_DRIVER_WAIT_MS` (120 s) only bounds a hang.
- **Read a terminal through the seam.** xterm draws with WebGL and leaves no text in the DOM. `window.__dadDriver` gives the terminals' text, screens and selections, and exists only in a bundle built with `VITE_DAD_DRIVER_SEAM=1`. `desktop-web` fails when an ordinary build contains it.
- **Print a computed value**, such as `$((6*7))`, and wait for the result, so that the typed line cannot satisfy the wait.

These traps read as bugs in the app until you know them:

- **xvfb must run at 96 DPI** (`-dpi 96`). At its default of 100 the page is scaled and WebDriver's pointer lands short of its target. The harness refuses such a window. A webview zoom has the same effect, so after a zoom drive the page by keyboard.
- **WebDriver types into a window that does not have the focus.** The first press is then also the window's focus-in, and the app claims the terminal's size at that moment, which can resize the grid under the drag. Wait for the grid to leave its 80×24 spawn size, which took about two seconds, and to hold still, before you measure a row. `selectRow` does this, and drags again when a resize explains a lost selection.
- **`WebKitWebDriver`'s Get Element Text can answer `""`** for text that is on screen. Read `innerText` in the page.
- **What the app's document says is ahead of the screen where an agent's page is.** The page's native view is shown, hidden and moved a moment after the document changes, and the display's pointer goes to whatever view is there. So a press on a question can still reach the page that covers it, and a place measured before the layout settled can lie beside the page (issue #3136). `answerQuestion` presses only once the document has the pointer on the button. Measure a place on a page right before each press, and wait until two readings agree (`steady`), and do not repeat a press that a page in its place did not answer: that hides a defect.
- **Escape inside a terminal goes to the agent.** Use the pane's **Back to dashboard** control.
- **More than one X window can carry the app's title**, so `setWindowFocus` tries each until the page reports the focus.
- **A stand-in agent that reads mouse reports must run under `stty -echo`** for its whole loop, or a report that arrives between two reads is echoed on the screen.
- **The window stays off the accessibility bus** (`NO_AT_BRIDGE=1`), which it would share with the whole desktop session. When that bus did not answer, windows did not come up, or the app crashed in `libatk-bridge` and the scenario ended with `invalid session id`.
- **OpenSSH takes the home directory from `getpwuid()` and not from `$HOME`**, so the window runs under `nss_wrapper` for its `known_hosts` to be the sandbox's. Do not write a test key into the real `~/.ssh`. The scenario's `sshd` also needs `AllowTcpForwarding` on for a Unix-socket forward.
- **The app starts each tunnel's `ssh` in its own session**, so one can outlive the window. Teardown ends the processes whose command line names the sandbox's own tunnel directory.

**Keep terminal writes ordered.** Tauri runs each async command as its own task, so two writes in flight can reach the PTY in either order. `sendTerminalInput` in `bridge.ts` therefore issues one write per terminal at a time. This tier found the swap, and `bridge.test.ts` ("delivers keystrokes to the PTY in the order they were typed") holds the fix.

## What it does not cover

- **macOS.** `tauri-driver` does not support it, because an embedded WKWebView has no WebDriver, so WKWebView is reached only [by hand](desktop-gui-manual-checks.md). `tauri-driver` supports Windows, which is not wired here.
- **A real agent in CI.** Except in `brief_016`, `brief_017` and `remote_windows_002`, the agent is a shell or a stand-in, and no agent credential belongs in this job (CLAUDE.md rule 5).
- **Most of resize and zoom**: growing the window, what a zoom past 110% does to the PTY, a zoom with the pane closed, opening or closing a pane while watching the PTY, and a real TUI's own view of a resize.
- **Most of a fleet**: three or more decks, a deck that waits or is not configured, one that comes back after a stop, and a pane on the far deck. The far deck shares this machine's filesystem, so nothing here shows a window drawing a far host's paths.
- **The sidecar and Replace daemon**: a debug binary carries no sidecar. Settings and orchestration launches are not reached either.
- **A release build.** It drives a `--debug` build with the seam.

## `theme-color` is not a behaviour the packaged app has

`index.html` carries a `theme-color` tag with `media` for each appearance. Do not count its effect in the window as a coverage gap. WebDriver reports no theme colour, and nothing in the Tauri stack reads the page's, so the window's native chrome does not follow it. This was last checked at tauri 2.13.0, tauri-runtime-wry 2.13.0, wry 0.58.2, tao 0.38.0 and webkit2gtk 3.1.0. That webkit2gtk binds `webkit_web_view_get_theme_color`, and none of the others calls it. To check again after an upgrade, run `grep -rniE 'theme.?color'` over those crates' sources.

## In CI

The `desktop-driver` job in `ci.yml` runs the tier under the `changes` gate, on `ubuntu-latest`. It is advisory for the reason the browser tier is, and more strongly. `TAURI_DRIVER_VERSION:` in that job is the one place the version is written: Renovate bumps it, and `driver-test.sh` reads it.
