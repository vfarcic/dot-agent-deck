# The view that holds a page with scripts

An agent's page with scripts is drawn in a native webview of its own, made by the `agent-page` crate (`desktop/agent-page`). A page without scripts stays in the sandboxed iframe `desktop/src/lib/fleetPage.ts` builds. The app does not open these views yet; PRD [#3038](https://github.com/vfarcic/dot-agent-deck/issues/3038) has the plan.

## Why not an iframe

A frame shares the app's web process. On WebKitGTK a page looping forever froze the main window, and the only thing between the frame and the app's commands was the secret key Tauri puts in its messages. A webview made by Tauri itself is no better on the second count: its page gets a working `invoke`. So the crate makes its webview with Wry, and does not depend on Tauri: there is no command handler in it to reach.

## What a page may do

Run its scripts and styles, draw, read `data:` pictures and fonts, load a script the deck bundles from `lib/<name>`, and send the deck a text with `window.ipc.postMessage`. No library is bundled yet; `Page::libraries` is where one is handed in.

**A text from a page is the page's word, not the user's.** A script can relabel a button to "Cancel" and swap what it sends, and the user's real press on it is then a real press. So the deck shows every text from such a page in full, outside the page, and sends it only when the user confirms it there.

## The protections

| Protection | What it is for |
| --- | --- |
| Content security policy, served with the page | Requests, frames, workers, forms |
| Its `sandbox` directive | An origin of the page's own, so no storage, and no popups |
| A proxy where nothing listens | `<link rel=preconnect>` and links pressed in the page, which connect and look names up whatever the policy says |
| Every navigation after the first refused | The page going elsewhere |
| WebRTC off | Its UDP does not go through a proxy, and WebKit has no policy directive for it |
| Fullscreen off | A page covering the deck's own question about what it sends |
| A heartbeat, and the process ended after five unanswered seconds | A script that never yields |
| The process ended on close | Dropping a view does not end a looping process: on WebKitGTK it ran on |
| At most 100 messages a second, 64 KiB each | A page flooding the app: without a limit one grew the app's process past 1.5 GB |

A system that lacks one of them does not get the page: `open` returns `OpenError::Unprotected` with a text for the app to show.

The app calls `close_all` before it exits, for the reason a close ends the process.

## Per platform

<!-- filled from the runs below -->

## The tests

`desktop/agent-page/tests/engine` opens the crate's own view on the real engine and looks for one way out per scenario. Each scenario runs again as `<name>::opened` with one protection switched off, and there it must find the way out. The switch is `open_without`, which exists only under the crate's `test-openings` feature; the crate's own dev-dependency turns that on, so a build of the app has no such function.

```bash
DAD_PAGE_ENGINE_TESTS=1 cargo nextest run -p agent-page --test engine
```

Without the variable the scenarios are listed as ignored, so `cargo test-fast` neither needs a display nor puts windows on yours. On Linux without a display, wrap it in `xvfb-run -a -s "-noreset"`. With the Nix WebKitGTK of the devbox shell, Xvfb also needs Mesa named: set `__EGL_VENDOR_LIBRARY_FILENAMES` to `50_mesa.json` of a Mesa from the same nixpkgs as `tauri-deps/flake.nix`, or the web process aborts on `Could not create default EGL display`.

To add a scenario, write a function in `scenarios.rs` that returns the `Breach` it saw and list it in `SCENARIOS` with what must be off for it to see one. Where one protection hides a hole in another, the scenario keeps the hiding one off in both runs, as `requests` does with the proxy.
