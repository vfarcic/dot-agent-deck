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
| A proxy where nothing listens | `<link rel=preconnect>` and links pressed in the page, which connect whatever the policy says |
| Content rules that drop every `http` and `ws` address (WebKit) | `<link rel=dns-prefetch>`, whose lookup goes past the policy and the proxy; the name itself can carry data out |
| Connecting ahead of a request off (macOS) | The same preconnect, which macOS makes past the proxy |
| Every navigation after the first refused | The page going elsewhere |
| WebRTC off, on Windows by a script of the deck's | Its UDP does not go through a proxy, and no engine has a policy directive for it |
| Fullscreen off | A page covering the deck's own question about what it sends |
| New windows and permissions refused | Popups, the user's place, the camera |
| A heartbeat, and the process ended after five unanswered seconds | A script that never yields |
| The process ended on close | Dropping a view does not end a looping process: on WebKitGTK it ran on |
| A limit on the memory of a page's process, and on how many pages are open | A page that takes the machine's memory while it goes on answering |
| At most 100 messages a second, 64 KiB each, whatever is in them | A page flooding the app: without a limit one grew the app's process past 1.5 GB |
| A script of the deck's, ahead of the page's in every frame | A page filling the clipboard |

A system that lacks one of them does not get the page: `open` returns `OpenError::Unprotected`, or the page ends with `End::Unprotected` before it loads where that shows only later. Both carry a text for the app to show.

### Memory

A thread of its own measures each page's process ten times a second and ends it past `MAX_PAGE_MEMORY`, so that happens too while the app's main thread is busy. Between two measurements a page can go past the limit. What is measured is the page's own process: on macOS and Linux that is what its script holds, and on Windows all of the page's browser. On macOS WebKit draws in a process the app's views share, and what a page takes there is not counted. A page whose memory cannot be measured for twenty seconds is ended as well.

The limit is 1.5 GiB, and four pages may be open at once, so they take 6 GiB at the most. Measured on WebKitGTK on 2026-12-26: Mermaid, D3 and Chart.js in one page, drawing a flowchart of 400 steps, 2000 linked points and a chart of 50,000 values, peaked at 728 MiB, and at 269 MiB on macOS, where the drawing itself is not counted; 20,000 shapes and a 4K canvas took 419 MiB, and an empty page 142 MiB.

### Messages

Every message counts, an object as much as a text, and one that is too long ends the page. **The deck can refuse a message only once the engine has copied it into the app's process**, so a page can still make the app hold one message as large as it can build. A text of 256 MiB took the app's process to 1.1 GiB on WebKitGTK and macOS 15, and to 532 MiB on macOS 26, before the page was ended. The page's own memory limit is what keeps that text from being larger still. A second one does not follow, as the page is ended by then.

### The clipboard, and WebRTC on Windows, are held by a script

WebKit and Chromium let a script copy while the user presses something, and have no setting an app can reach that says otherwise. So `src/guard.js` runs first in every frame of a page, and takes away `document.execCommand`, `navigator.clipboard`, and keeps the page from hearing `copy` and `cut`. **It is a weaker kind of protection than the others**: it holds as long as no engine gives a script another way, where the rest are the engine's or the system's own.

On Linux what is selected is on a clipboard at once, the one a middle click pastes, and a script can select without any press. So there `src/selection.js` also takes away the ways a script selects text, and gives each text field a caret before a script can focus it, as WebKit otherwise selects all of the field. A field in a shadow tree that the page's HTML declares is not covered.

On Windows a script takes WebRTC away in the same manner: Chromium's switch for it, `--force-webrtc-ip-handling-policy`, let WebView2 send UDP all the same.

The user's own copy goes on working and copies what is selected. What is selected is the page's to draw, so it can show one text and change it before the key is pressed.

### On exit

The app calls `close_all` before it exits, for the reason a close ends the process.

## Per platform

**Linux (WebKitGTK).** Each page has a web process of its own, and `terminate_web_process` ends a looping one. The content rules are compiled into `dot-agent-deck/page-filter` in the user's cache folder. The engine's own setting against name prefetching does nothing since WebKitGTK 2.48.

**macOS (WKWebView).** Each page has a web process of its own. Measured on GitHub's macOS 26 runner: while a page looped, the app's main thread stood still for 90 ms at most. What WebKit offers no public call for goes through private API, each looked for before it is used, and the page is refused where one is missing:

| Private API | What for | Where it is missing |
| --- | --- | --- |
| `-[WKWebView _killWebContentProcessAndResetState]`, else `_killWebContentProcess` | Ending the page's process | Refused: a looping page could not be stopped |
| `-[WKPreferences _setPeerConnectionEnabled:]` | WebRTC off | Refused |
| `-[WKWebView _webProcessIdentifier]` | Which process to measure | Refused |
| `_WKWebsiteDataStoreConfiguration`'s `setAllowsServerPreconnect:` and `-[WKWebsiteDataStore _initWithConfiguration:]` | Preconnect off | Refused |
| `-[WKPreferences _setDNSPrefetchingEnabled:]` | Name prefetching off before Safari 18.4 | Ignored: the content rules do it from there on |

The proxy does not stop a page from reaching the Mac's own addresses, `127.0.0.1` among them: measured on macOS 26, with the policy and the content rules off. Those two are what holds there.

The proxy is public but starts at macOS 14, so pages with scripts are refused on macOS 13 and older, which the app itself still starts on. The proxy's functions are looked up while running: linked, they would keep the whole app from starting there. That is also why Wry's `mac-proxy` feature stays off.

**Windows (WebView2).** Each page has a browser process and a data folder of its own, and ending that process ends the page. The crate holds the process open from the start, so its number cannot come to mean another process; where Windows does not let it be ended, the app gets `Event::NotEnded`. Chromium connects for some requests before its policy drops them, so there the proxy is what keeps the connection in. WebView2 has no switch for fullscreen, which there fills only the page's own rectangle. No test sees a name lookup on Windows, and no release publishes a Windows build yet, so CI records the result there and does not block on it.

## The tests

`desktop/agent-page/tests/engine` opens the crate's own view on the real engine and looks for ways out. Each scenario runs again as `<name>::opened` with its protections switched off, and there it must see every route it names, or it fails: a route that is not seen getting out when it may has not been tried at all. After a full run the routes without such a control are printed, with the reason. The switch is `open_without`, which exists only under the crate's `test-openings` feature; the crate's own dev-dependency turns that on, so a build of the app has no such function.

### What they showed

On 2026-12-27, in CI, on the WebKitGTK of Ubuntu's runner, macOS 26.7 and 15.8, and WebView2. "Held" means nothing got out with everything on, and the same check saw each named route get out with its protections off.

| | Linux | macOS 26 | macOS 15 | Windows |
| --- | --- | --- | --- | --- |
| A looping page ended, the app answering throughout | Held | Held | Held | Held |
| Its process gone after a close | Held | Held | Held | Held, no control: WebView2 ends it itself |
| Memory, also while the app is busy | Held | Held | Held | Held |
| Messages: floods, objects, too long | Held | Held | Held | Held |
| Requests, children, WebSocket, beacon | Held | Held | Held | Held |
| Audio and video | No control: needs GStreamer's plugins | Held | Held | Held |
| Preconnect | Held | Held | Held | No control: it made none |
| A name looked up ahead (`dns-prefetch`) | Held | Held | No control: none seen with everything off | Not seen by any test |
| WebRTC | Not in this build | Held | Held | Held, by a script |
| Navigation, popups, a second load | Held | Held | Held | Held |
| Storage, the deck's handlers | Held | Held | Held | Held |
| Permissions | Held | No control | No control | No control |
| Fullscreen | Held | Held | Held | No switch |
| Clipboard, by a script | Held, the middle-click one too | Held | Held | Held |

Two pages not hearing each other, and an address for another app (`mailto:`) going nowhere, held on all four and have no control anywhere. macOS 14, the oldest a page opens on, is not checked: GitHub offers no such machine any more. macOS 15 was checked from a temporary commit; CI runs macOS 26. On macOS 15, 3 of about 160 test processes failed before a page was opened, because the test's own plain view did not answer within 20 or 60 seconds; the cause is not known.

```bash
DAD_PAGE_ENGINE_TESTS=1 cargo nextest run -p agent-page --test engine
```

Without the variable the scenarios are listed as ignored, so `cargo test-fast` neither needs a display nor puts windows on yours. On Linux without a display, wrap it in `xvfb-run -a -s "-noreset"`. With the Nix WebKitGTK of the devbox shell, Xvfb also needs Mesa named: set `__EGL_VENDOR_LIBRARY_FILENAMES` to `50_mesa.json` of a Mesa from the same nixpkgs as `tauri-deps/flake.nix`, or the web process aborts on `Could not create default EGL display`.

On macOS a name lookup is heard by the test's own name server, for one made-up domain. macOS asks it once a file says so; without the file the scenarios whose control is a lookup fail as `::opened`:

```bash
printf 'nameserver 127.0.0.1\nport 53535\n' | sudo tee /etc/resolver/page-engine.example.com
```

To add a scenario, write a function in `scenarios.rs` that returns what it saw get out, and list it in `SCENARIOS` with what must be off and everything it must then see. Where one protection hides a hole in another, the scenario keeps the hiding one off in both runs, as `requests` does with the proxy. A press or a copy goes through the window system or the engine's own command (`agent_page::probe`), so the engine takes it for the user's. These replace what is on your clipboard.

To measure the libraries, put `mermaid.min.js`, `d3.min.js` and `chart.umd.min.js` in a folder and name it in `DAD_PAGE_ENGINE_LIBRARIES`, which adds `the_libraries_draw_large_diagrams`.
