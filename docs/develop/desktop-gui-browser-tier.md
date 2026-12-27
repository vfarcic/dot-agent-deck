# The desktop app: the browser tier

Read this before you write, run or debug a Playwright spec in `desktop/e2e`. The tier serves the production bundle and drives it in Chromium and in Playwright's WebKit, over fixture data. It is where you assert what jsdom cannot: layout, painted colour, real events, focus and tab order, media queries, and storage across a reload. The header of each spec says what it covers.

## Running it

From `desktop/`:

```sh
pnpm exec playwright install --with-deps chromium webkit   # once; --with-deps runs apt with sudo, for WebKit
pnpm test:browser                                          # both engines
pnpm test:browser --project=chromium                       # one engine
pnpm test:browser overview-scroll                          # one file
pnpm test:browser:types                                    # type-check the specs; Playwright does not
```

There is no build to run first: Playwright's `webServer` runs `vite build` and serves the result with `vite preview`. A failing run writes a trace and a screenshot under `desktop/test-results/`, which `pnpm exec playwright show-trace <path>` opens. `@playwright/test` is pinned to an exact version because the version selects the browser builds. On a box set up with `scripts/box/bootstrap.sh`, `--desktop --repo <url>` installs the browsers.

The build goes to `desktop/dist`, so two runs in the same checkout overwrite each other's bundle. Run them from separate worktrees: each run serves its own bundle on its own free port. To iterate without rebuilding:

```sh
./node_modules/.bin/vite build
./node_modules/.bin/vite preview --port 4300 --strictPort --host 127.0.0.1 &
until curl -sf http://127.0.0.1:4300/ >/dev/null; do sleep 0.2; done
DAD_BROWSER_REUSE_SERVER=1 DAD_BROWSER_PORT=4300 pnpm test:browser overview-scroll
```

- `DAD_BROWSER_PORT=<port>` pins the port. On its own it reuses nothing, and a run fails when the port is taken.
- `DAD_BROWSER_REUSE_SERVER=1` reuses the server on that port (4173 when unset). The specs then test the bundle that server holds, which is as old as its last build. Wait until it answers before you start the run, or Playwright starts its own server on the same port. CI ignores the variable.

**The `webkit-warm-up` project** runs before the `webkit` one and asserts nothing. It pays for the first use of WebKit on a CI runner under its own three-minute limit, which otherwise exhausts the first test's 30 seconds.

## One devbox gotcha, handled by the config

**Symptom:** each WebKit test fails with `browserType.launch: Host system is missing dependencies to run browsers`, naming libraries the machine has.

**Cause:** Playwright checks the host with the first `ldd` on `PATH`. In a devbox shell that is Nix's, which does not read the host's library cache. `playwright.config.ts` handles this by putting `desktop/scripts/host-ldd` first on `PATH` when the `ldd` found is Nix's. After a check that passes, Playwright skips it for 30 days, so the problem can seem to come and go.

**For a run the config does not cover**, such as `playwright` started outside `desktop/`, put the system tools first: `env PATH="/usr/bin:/bin:$PATH" pnpm test:browser`. Do not use `PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS=1`: it hides a library that really is missing until the browser crashes.

## Fonts: why a layout test passes locally and fails in CI

Text width depends on the installed fonts, and on Linux both engines find them through fontconfig. CI's image has a different set from a developer's machine, so a layout can fit in one and overflow in the other. [`desktop/e2e/fonts/ci-fonts.conf`](../../desktop/e2e/fonts/ci-fonts.conf) loads only the font directories that match CI. From `desktop/`:

```sh
FONTCONFIG_FILE="$PWD/e2e/fonts/ci-fonts.conf" pnpm test:browser
```

- **Verify a layout fix under both font sets, in both engines**: your own fonts, and this file. A fix that passes under one has fitted one set of glyph widths.
- Fontconfig skips a missing directory without a warning. Check first that `FONTCONFIG_FILE="$PWD/e2e/fonts/ci-fonts.conf" fc-list` lists fonts from all seven: `dejavu`, `liberation`, `freefont`, `noto`, `wqy`, `ipafont-gothic` and `tlwg`.
- Do not stand in a config with DejaVu alone for CI. It fails specs that pass in CI.
- The file does nothing on macOS, where the browsers do not use fontconfig.

## Keys and focus that depend on the host (issue #2277)

The suite is meant to pass on a macOS host too. The host's engine, and not the page, decides some keys, so use the helpers in `desktop/e2e/support/host.ts`:

| On a macOS host | Use |
|---|---|
| A click in WebKit does not focus a button, and takes focus off the one that had it. | `pressLeavingFocus` to open a dialog when the spec asserts where focus returns. A control that keeps something shown while hovered or focused must read the current state, and not the one from its last render. |
| Tab in WebKit skips buttons, checkboxes and links. | `nextControl` and `previousControl`, which press Option+Tab there. |
| The paste key is Cmd+V. | `hostPastesWith`. |

Two more traps are about timing. Hold an arrow key until a focused region has moved, because a tap of a millisecond can leave it where it was in WebKit on macOS. And when the page changes something on its own after a short time, act from inside the page, because a separate Playwright call can arrive too late on a loaded runner (`upgrade-all.spec.ts`). A test that presses dozens of keys can exceed its 30 seconds at CI's four workers, so split it.

## What it does not cover

- **The real window.** There is no IPC, event stream, daemon, PTY, window chrome or webview zoom here. [The driver tier](desktop-gui-driver-tier.md) reaches part of that.
- **The engines that ship.** Playwright's WebKit is built from WebKit's sources, and it is neither your distribution's WebKitGTK nor WKWebView. A bug it finds is probably real for the app, and a bug it misses may still be there.
- **macOS and Windows hosts in CI.** The job runs on Linux.
- **Reach by keyboard over a whole screen.** Specs check that a dialog contains focus, or the stop next to one control. None walks a screen's controls to show that each can be reached.
- **What an engine does with `theme-color` and `media`.** `appearance.spec.ts` checks the tags are well-formed. [The driver tier's page](desktop-gui-driver-tier.md#theme-color-is-not-a-behaviour-the-packaged-app-has) says why that is enough.

The palette guards in linkage-check do not replace this tier, nor it them. They read the stylesheet as text in a required check, and this resolves colours in an engine in an advisory one ([desktop-gui-appearance.md](desktop-gui-appearance.md#the-guards)).

## In CI

The `desktop-browser` job in `ci.yml` runs the tier under the `changes` gate. It is advisory because it needs a run history without flakes caused by the runner before it could be required, and requiring it is a deliberate `scripts/apply-branch-protection.sh` change. The apt download, the apt install and the suite each have their own time limit, with the reasons beside them in `ci.yml`, so a slow mirror does not use up the suite's time.

The three desktop jobs upload their JUnit reports as `vitest-attempt-<n>`, `playwright-junit-attempt-<n>` and `desktop-driver-junit-attempt-<n>`. A job that failed before its tests started has no report.
