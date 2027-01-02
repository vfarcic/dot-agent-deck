# The view that holds a page with scripts

An agent's page with scripts is drawn in a native webview of its own, made by the `agent-page` crate (`desktop/agent-page`). A page without scripts stays in the sandboxed iframe `desktop/src/lib/fleetPage.ts` builds. The Brief tab chooses between the two ([In the Brief tab](#in-the-brief-tab)). PRD [#3038](https://github.com/vfarcic/dot-agent-deck/issues/3038) has the plan.

## Why not an iframe

A frame shares the app's web process. On WebKitGTK a page looping forever froze the main window, and the only thing between the frame and the app's commands was the secret key Tauri puts in its messages. A webview made by Tauri itself is no better on the second count: its page gets a working `invoke`. So the crate makes its webview with Wry, and does not depend on Tauri: there is no command handler in it to reach.

## What a page may do

Run its scripts and styles, draw, read `data:` pictures and fonts, load one of [the libraries the app bundles](#the-libraries), and send the deck messages. It has [one documented call](#what-a-page-and-the-deck-say-to-each-other) for that, `deck.send`.

**A text from a page is the page's word, not the user's.** A script can relabel a button to "Cancel" and swap what it sends, and the user's real press on it is then a real press. So the deck shows such a text in full, outside the page, before it sends it, and sends it only when the user confirms it there.

## Who does what

| Part | What it is for |
| --- | --- |
| `desktop/agent-page` | The view, its protections, the app's keys while a page has the keyboard |
| `desktop/src-tauri/src/agent_page.rs` | Commands for the app's document, the event `desktop://agent-page`, zoom, and ending every page with the document that opened it |
| `desktop/src/lib/agentPageNative.ts` | Those commands as the host uses them: calls about a page in order, versions, the theme |
| `desktop/src/components/AgentPageHost.tsx` | The page's place in the app: its size, when it is hidden, what it says once it is over |
| `desktop/src/components/AgentPageSend.tsx` | The deck's own questions: send this text, open this address |
| `desktop/src/lib/agentPage.ts` | What a page may ask for, checked, and the way from there to the app's press path |
| `desktop/src/lib/agentPageDocument.ts` | What the deck puts into the page: `deck.send` and the bridge |
| `src/page_libraries.rs` | The list of libraries |
| `src/catalog_examples/` | The examples the catalog shows agents. `desktop/e2e/catalog-examples.spec.ts` runs the pages with the bundled libraries; a unit test in `src/fleet_view.rs` runs `view-jq.sh` and `view-python.sh`, which make the view's JSON from an HTML file, because agents that escaped the HTML by hand broke their pages |

Every command refuses any webview but the app's own, as its first statement; `webview_boundary_tests.rs` checks that. A page's view is not a Tauri webview and has no route to a command in the first place.

**A native view covers whatever the app draws in its place**, whatever its `z-index`, and is not clipped by what it is in. So the host is told when a dialog, menu or popover is open over it (`obscured`), hides the view while the deck asks something, and needs a place that does not scroll.

On Linux a page can only lie over the app's own webview in a `GtkOverlay`, which `agent_page::prepare` puts that webview into as the app starts. Where that fails the app runs on, and says that a page could not be opened.

**A view opens hidden.** The host shows it once it is the page to be seen, nothing is over it and it is in its place, so a page that opens late does not cover a dialog that came meanwhile. On Linux the menu of a `<select>`, and that of the other mouse button, are windows of their own, so hiding the page closes them, and a hidden page opens none. On macOS a hidden page is taken out of the window: WebKit makes a page that calls `focus` the one the window's keys go to, hidden or not, and on macOS 26 one had the keyboard before it was ever shown.

The pages end when the app's document is reloaded or goes elsewhere, its window is destroyed, its web process ends, and when the app exits. An `open` that was under way when the document went is dropped too.

### When a process does not end

Closing a view asks the system to end its process, and the crate then watches until that process is gone. Until then the page counts towards the pages that may be open, and after three seconds the crate says `Event::StillRunning` and tries again every three seconds. The app shows a notice until the process is gone or the user closes the notice (`desktop/src/lib/agentPageLeft.ts`), also when the page's own place or the document that opened it is gone. A page whose process the crate never learned of counts as gone. A new page waits up to four seconds for one that was closed just now.

For that, and for measuring, the crate has to know which process is a page's, and that it is still the same one when its number was given again:

- **Linux** does not say, so pages start one at a time: the process that is new while one page loads is taken for that page's. Two new ones at once are taken for neither, and a page without a process to measure is ended after twenty seconds.
- **macOS** says, by a private getter. It and Linux remember the time the process started beside its number.
- **Windows** gives a handle, which stays that process's.

### The keyboard

A page with the keyboard gets every key, so the crate takes the app's own ahead of it: zoom, New agent, and F6, which brings the keyboard back to the app. The host hands the first two to the app's own handlers as though they had been pressed there. A button above the page leads into it by keyboard. `desktop/agent-page/src/keys.rs` has the list, and **a new app-wide shortcut has to be added there**, or it does nothing while a page has the keyboard.

## What a page and the deck say to each other

```js
const { status, reason } = await deck.send("Ship it", { decision: "release" });
```

`status` is `sent`, `cancelled` or `refused`, with a `reason` for the last. The promise never rejects. It settles when the user has answered, so a form can wait for it; a second call meanwhile is refused. `decision` is the same key as `data-fleet-decision`.

What an author can write in a page without scripts works here too, through the same bridge (`fleetPageBridge` in `fleetPage.ts` makes both): `data-fleet-prompt` with `data-fleet-decision`, `data-fleet-open`, web links, `data-fleet-ref` badges, which open their target when pressed, the marks on answered decisions, and the theme's values. Two things differ. Every text goes to the deck's Send panel, so `data-fleet-review` changes nothing. And a page's script can take a web link over with `preventDefault`.

**The app decides nothing from what a page says about itself.** Where the text is one that a button of the page declares, the app takes that button's decision from its own copy of the HTML, not from the message (`agentPagePress`); a script's word for a decision counts only for a text that no button declares, and the press path checks it as it does any other. The message also names the button pressed, by the key the script-free frame uses. That only chooses between buttons that send the same text for the same decision in the app's copy. Badges and decision marks go from the app to the page, never back.

**A badge in a page with scripts proves nothing to the user**, as the page's scripts can change it once the deck has filled it in. `docs/brief.md` tells the user to check a badge that matters on any page, as a page's look does not tell whether it has scripts. Nothing in the page's own document could make that safe.

A text may have 4000 characters, counted in code points as the app and the daemon count. `deck.send` refuses a longer one itself, with the reason. A button's goes to the app as its beginning, marked `cut`, and the deck's question says so and offers no Send. The app checks the length again, whatever the page did.

A text or decision with half of a surrogate pair is refused in both places too (`FLEET_HALF_CHARACTER`, `AGENT_PAGE_HALF_DECISION`): the daemon's strings cannot hold one, and a repaired text is not the one the user confirmed.

After a send the deck could not confirm, the page's `reason` is a short one (`told` in `AgentPageSendResult`). The deck's own sentence is about its line under the page.

What the deck tells a page is data: the crate's `tell` puts it in the page as one string, which the deck's script parses. That script runs ahead of the page's own and keeps the built-ins it needs, so `deck.send` goes on working in a page that replaces them. On Windows that is less sure: there the text leaves through WebView2's own `chrome.webview.postMessage`, and a page that had replaced `call`, `apply`, `Object.defineProperty` and more got no message out any more. **The bridge for buttons, badges and new versions does not have that**: a page that breaks `Function.prototype.call` loses those, while `deck.send` goes on on WebKit.

A page can read all it is told, so nothing goes there that the agent may not see.

### Opening a link

The deck opens nothing because a page says so. It shows the whole address in its own panel, and opens it when the user presses Open there. The page cannot tell the deck whether the user acted: a script can press its own links, or put one under the pointer, so a press in the page proves nothing. **The user's action is the press in the deck's panel, and it is as strong as the one that sends a text**: the panel is in the app's document, the page is hidden while it is there, and a press counts only once the panel has been there for half a second. Only `http` and `https` addresses without a password in them, and the places `data-fleet-open` knows, can be opened.

### New versions

A new version of the page is merged into the open one by section `id`, as in a page without scripts. In a part the version does not change, what the user typed and what a script drew stay, and so does what a script set on the root element. The scripts do not run again. After each merge, and each change of theme, the document gets the event `deck-update`. **A script that writes into the agent's own elements should do so in one with an `id`**, or a merge that changes something beside it can put the agent's text back.

A version with other scripts cannot be merged, as the old ones have run. It is opened anew, and what was typed is gone.

## The libraries

```html
<script src="lib/mermaid.js"></script>
<script src="lib/chart.js"></script>
<script src="lib/d3.js"></script>
```

A page gets one only by asking for it. They come from the app and not from the network, and are not in the app's own JavaScript bundle.

**The versions are in `desktop/package.json`**, exact, where Renovate raises them. `src/page_libraries.rs` is the one list, and reads each version from there at compile time, so text in the Rust part can print it with `PageLibrary::version`. A test fails when a version is not exact or the lockfile has another one, and the build refuses to embed a file whose installed package has another one.

`desktop/src-tauri/build.rs` embeds the files from `desktop/node_modules`. `tauri build` fails without them; a plain `cargo build` or test, which needs no Node, embeds those that are installed at the right version and warns of one that does not match. To add a library, add the npm package, list it there, add it to `ignoreDependencies` in `desktop/knip.jsonc`, and add a scenario that draws with it. It has to be one file that needs nothing else and no `eval`, which the policy refuses.

They add 4.2 MB to the app, of which Mermaid is 3.7 MB; compressed, as in a download, about 1.2 MB.

**Licences.** Mermaid and Chart.js are MIT, D3 is ISC, and what they are built from is under MIT, ISC, BSD, Apache 2.0, the Unlicense, or, for DOMPurify, Apache 2.0 or MPL 2.0 at one's choice. These allow it, and all but the Unlicense ask for their notices to come along. The repository has no file of third-party notices, so `build.rs` puts the licence texts of a library and of the packages under its `dependencies`, type packages left out, in a comment at the top of the file it serves. Where a package has no licence file, the comment names its licence and author.

## In the Brief tab

`FleetPage` in `FleetView.tsx` draws every page and keeps its presses, marks and dock. An `HtmlPage` is drawn in the iframe, whatever it holds. A `ScriptPage` (catalog version 4) with scripts is drawn in the native view, one without scripts in the iframe, and one over the size limit not at all (`agentPageNeedsNative`). A browser has no native view, so there a page with scripts is a notice.

- **Presses.** `onSend` ends in the tab's own `pagePress`, which refuses a text while an earlier press of the same text may still reach the agent. A text that no button declares has the text itself as its key.
- **Press again.** Nothing on the page the app can see sends such a text again, so each warning about one offers Press again itself, wherever it is drawn, and it goes through the deck's confirm step in the dock (`agentPageOwnPress`). A text the app knows was pressed on a button the page no longer has is not offered: the agent withdrew that choice.
- **The decision of a text.** The deck cannot read it from the page's HTML as it can a button's, so the app sends it with the press, and the deck keeps it and lists it (`decision` on `FleetControl`, `TypedPress` and `FleetDelivery`). An app that restarted, and another app on the same deck, hold the decision from that list. The agent never gets it.
- **The page's key** is the deck, the agent, its daemon process and the component, not the view or its revision, so a new version is merged into the open page.
- **Covered.** `visible` is off while the user is on another tab, and `obscured` is on while a layer registered above the agent's pane is open (`useNoOverlayAbove`). **A new dialog, menu or popover over the pane has to register its layer**, or the page covers it.
- **Notices.** The toasts and the approval marker are drawn over the pane and hide nothing, so the page gives up the height they cover (`roomIn` in `AgentPageHost.tsx`), and is hidden only when less than `LEAST_SIZE` is left. **A new surface of that kind goes into `COVERS`**; `overlayLayers.test.ts` fails until it is accounted for.
- **Clipping.** Nothing of the app's clips a native view, so the host gives it only the part of its place that is inside the window and inside each element around it that clips (`seenOf`), and hides it when less than `LEAST_SIZE` of that is left.
- **The place.** A view with a page in a native view does not scroll: the page fills the room left, its dock is under it, and the view's other components scroll in an area of their own (`.fleet-beside`).
- **One adapter.** `appAgentPageNative` gives the app's only one, as an adapter keeps what it knows of each open view.

The daemon says whether an `HtmlPage` has scripts with `has_scripts` in `src/fleet_page_html.rs`, and the app with `agentPageHasScripts`. `tests/fixtures/fleet_view/page_script_cases.json` holds both to the same answers. On malformed HTML they can differ, which changes only what the agent is told: the app never runs the scripts of an `HtmlPage`.

## The protections

| Protection | What it is for |
| --- | --- |
| Content security policy, served with the page | Requests, frames, workers, forms |
| Its `sandbox` directive | An origin of the page's own, so no storage, and no popups |
| A proxy at `127.0.0.1` port 1, where normally nothing listens | `<link rel=preconnect>` and links pressed in the page, which connect whatever the policy says |
| Content rules that drop every `http` and `ws` address (WebKit) | `<link rel=dns-prefetch>`, whose lookup goes past the policy and the proxy; the name itself can carry data out |
| Connecting ahead of a request off (macOS) | The same preconnect, which macOS makes past the proxy |
| Every navigation after the first refused, but for a place inside the page | The page going elsewhere |
| WebRTC off, on Windows by a script of the deck's | Its UDP does not go through a proxy, and nothing in the policy above stops it |
| Fullscreen off | A page covering the deck's own question about what it sends |
| New windows and permissions refused | Popups, the user's place, the camera |
| A heartbeat, and the process ended after five unanswered seconds | A script that never yields |
| The process ended on close, and watched until it is gone | Dropping a view does not end a looping process: on WebKitGTK it ran on |
| A limit on the memory of a page's process, and on how many pages are open | A page that takes the machine's memory while it goes on answering |
| At most 100 messages a second, 64 KiB each, whatever is in them, and 100 loads from the app in all | A page flooding the app: without a limit one grew the app's process past 1.5 GB |
| The way into the app in a script world of its own (WebKit) | A page handing the app something larger than it may, which the app could refuse only once it had it |
| Drawing in the page's own process (macOS) | A page's canvases taking memory in the process all views share, where nothing measures it |
| A script of the deck's, ahead of the page's in every frame | A page filling the clipboard |

Where the crate finds that it cannot put one of them in place, `open` returns `OpenError::Unprotected`, or the page ends with `End::Unprotected` before it loads where that shows only later. Both carry a text for the app to show. What a system goes without and still gets the page is under [Per platform](#per-platform).

### Memory

A thread of its own measures each page's process and ends it past `MAX_PAGE_MEMORY`, so that happens too while the app's main thread is busy. It asks to wait 100 ms between two measurements, down to 10 ms while the page grows or is near the limit (`next_sample` in `src/watchdog.rs`). Between two measurements a page can go past the limit. What is measured is the page's own process: on macOS and Linux that is what its script holds, and on Windows the page's browser process and its direct children. There, a listed child that runs and cannot be read fails the whole measurement, and one that has ended counts as nothing (`src/shares.rs`). Not in the sum are a process that starts after the list was taken, one that is not a direct child of the browser process, and those missing where Windows stops giving the list midway. **On macOS WebKit has a process that draws for all of the app's views, and what a page takes there is not counted.** So the crate turns off drawing canvases there, which is a private switch and may go; the crate has no such switch for WebGL and the page's own elements. The scenario `a_page_hoarding_drawings_is_ended` prints how far a page got that process with each kind. On GitHub's macOS 26 runner, which has a virtual graphics card, on 2026-12-27: both kinds counted towards the page and ended it at the limit, with 1574 MiB of canvases and 1620 MiB of WebGL, while the shared process took 10 MiB at most. A Mac with a graphics card of its own was not measured. A page whose memory cannot be measured for twenty seconds is ended as well.

**How far past the limit a page gets depends on how late the measuring thread wakes up** (issue #3131). Measured on GitHub's macOS 26 runner on 2027-01-01: reading the memory took 0.04 ms at the median, but a sleep of 10 ms ended 37 ms late at the median and one of 60 to 100 ms 73 ms late, in one case 447 ms. A higher quality of service for the thread changed nothing. A page grew by up to 13 GiB in a second there, on the fastest of the runners seen. With 100 ms between measurements a page could take half the limit more in between, and in the v0.52.6 release's run one did.

**On macOS only WebKit knows which process a page runs in, and says so on the main thread.** The crate asks when that process first asks the app for the page, before any of its scripts runs, and again at each beat. When it asked at the beats alone, one second apart, a page that grew as it loaded was not measured at all in 7 of 8 runs.

The limit is 1.5 GiB a page, and four pages may be open at once. That is where pages are ended and not the most they can take: see above for what is not counted, and a page can pass the limit between two measurements. Measured on 2026-12-27: Mermaid, D3 and Chart.js in one page, drawing a flowchart of 400 steps, 2000 linked points and a chart of 50,000 values, peaked at 730 MiB on WebKitGTK from nixpkgs and at 865 MiB on Ubuntu 26.04's, and at 269 MiB on macOS, where the drawing itself is not counted. On Ubuntu that took turning off the drawing of a canvas through OpenGL, which without a graphics card made it 1730 MiB, past the limit. Measured on nixpkgs' on 2026-12-26: 20,000 shapes and a 4K canvas took 419 MiB, and an empty page 142 MiB.

### Messages

Every message counts, an object as much as a text, and a text that is too long ends the page.

The app can refuse a message only once the engine has copied it into the app's process. **On Linux and macOS no message longer than the limit gets that far.** The engine's way into the app, `webkit.messageHandlers.ipc`, exists only in a script world of the deck's own, which shares the document with the page but none of its objects or functions. The page's `window.ipc` sends its text as an event of the window; `src/courier.js`, in the other world, hears it, looks at its kind, its length and how many there were, and passes on the text or a number that says what was wrong. A page can send such events itself, and gets no further with that. The limits in the app stay, for the day that something gets past the courier. Measured on WebKitGTK on 2026-12-27: with a text of 128 MiB, an array as large, 2000 texts of 1 MiB and 20,000 of 64 KiB sent past `window.ipc`, the app's process grew by 16 MiB at most; without the courier's limits the text alone made it grow by 510 MiB.

**On Windows a page reaches the engine's way in**, `chrome.webview.postMessage`, as WebView2 gives it to the page's scripts and the crate has no script world of its own there. So there a page can still make the app hold a message as large as the page can build within its memory limit. Measured on 2026-12-27: a text of 128 MiB made the app's process grow by 511 MiB, and then the page was ended. An array as large made it grow by 644 MiB, and the page was not ended, as an object is only counted, so it can send the next one.

### The clipboard, and WebRTC on Windows, are held by a script

WebKit and Chromium let a script copy while the user presses something, and we found no setting an app can reach that stops it. So `src/guard.js` runs first in every frame of a page, and takes away `document.execCommand`, `navigator.clipboard`, and keeps the page from hearing `copy` and `cut`. It also takes away `document.open`, `write` and `writeln`: called once the page has loaded, they take every listener off the window, the guard's too. What the guard calls it keeps from before the page's first script, so a page that replaces the built-ins changes nothing for it. **It is a weaker kind of protection than the others**: it holds as long as no engine gives a script another way. Most of the others are the engine's or the system's own.

On Linux what is selected is on a clipboard at once, the one a middle click pastes, and a script can select without any press. So there `src/selection.js` also takes away the ways we found for a script to select text by itself, and gives each text field a caret before it is focused, as WebKit otherwise selects all of the field. The page can hear that as a `select` event once the field is in it. An email or number field has no caret to set, so it is given another value and its own again; no event of that was seen, but from then on the field no longer follows its `value` attribute. `getRangeAt` gives a page a copy: the engine's own range moves the selection with it. `src/linux.rs` turns off text fragments (`#:~:text=`), which select what they name; WebKitGTK has that switch for apps since 2.42, and on an older one they stay on. It hears of a shadow tree only when a script makes it, so the crate renames the attribute that declares one in the page's HTML (`shadowrootmode`), and such a tree is not made. It takes each `<template` in the HTML for a tag, also in a script or a comment (`without_declared_shadows` in `policy.rs` says why), so a script that writes `"<template shadowrootmode=open>"` finds the word renamed in its own text.

**How the ways were looked for**, on WebKitGTK 2.52.6 on 2026-12-30. In its source one function fills this clipboard, `WebEditorClient::updateGlobalSelection`, on each change that leaves a range selected, so what calls `FrameSelection::setSelection` and the interface files (`*.idl`) gave the candidates. Then a script in a page called the functions and set the setters of the 144 interfaces it could get an object of, 1930 members with up to 30 sets of arguments each, and looked for a selection after each call. With the guard off it found `window.find`, `selectSubString`, `execCommand`, the calls of `Selection`, those of the engine's own range and a change of a field's `type` by itself; with it on it found none. The guard then also held the change of `type` on a focused box, which is open now (below); the search was not repeated. `a_script_does_not_fill_the_middle_click` tries each of the other kinds, text fragments, and fields added while a focus is under way. What that cannot show: a way that needs other arguments, several calls in a row or a later moment, one through an interface it had no object of, and `document.startViewTransition`, which it left out. Another version of WebKit can add a way.

**A script can still put a text of its own on the middle-click clipboard, by turning a checkbox or a button that has the keyboard into a text field.** It focuses the box, which a script can do by itself, and changes its `type`; WebKit then selects the field's text. So the user's next middle click, in any program, can paste a text the page chose. It cannot read that clipboard this way. Closing it at the moment of the change would need a guard on each of the ways to change that attribute (the property, `setAttribute` and its variants, the attribute's own node, the attribute map), and making each box a text field ahead of that broke honest forms: a file field lost the file in it, and a page that watches for the change got into a loop. So it is open, and no scenario claims otherwise.

**A script can also change what the user selected.** When both ends of the user's selection are in one text node and a script puts other text between them, WebKit puts the changed text on the middle-click clipboard. When it gives the keyboard back to a field in which the user had selected something, that part of the field is selected again, with the text the field has by then. Both need a selection the user made.

On Windows a script takes WebRTC away in the same manner: Chromium's switch for it, `--force-webrtc-ip-handling-policy`, let WebView2 send UDP all the same.

The user's own copy goes on working and copies what is selected. What is selected is the page's to draw, so it can show one text and change it before the key is pressed.

### On exit

The app calls `close_all` before it exits, for the reason a close ends the process.

## Per platform

**Linux (WebKitGTK).** Each page has a web process of its own, and `terminate_web_process` ends a looping one. The content rules are compiled into `dot-agent-deck/page-filter` in the user's cache folder. The engine's own setting against name prefetching does nothing since WebKitGTK 2.48.

**View transitions are off in every page on Linux, because one ended the app.** On WebKitGTK 2.52.6 under Xvfb, where WebKit had turned hardware acceleration off, `document.startViewTransition()` in a page ended the app's own process with a segmentation fault, with a callback and without one. A transition makes the page's process ask the app's to composite, also where compositing is off (`requiresCompositingForViewTransition` in WebKit's `RenderLayerCompositor.cpp`, unlike the reasons beside it that look at the triggers the app allows). The app's side then has no `AcceleratedBackingStore` and calls `update` on it all the same. A desktop with hardware acceleration was not tried. `features_off` in `src/linux.rs` turns the feature off whatever the hardware, so `document.startViewTransition` is not there for a page. It also turns off transitions from one document to the next (`@view-transition`), which run the same code under a setting of their own; a page here has no second document to go to. WebKitGTK 2.52.6 has none for a single element. The switch came with WebKitGTK 2.42, and the call with 2.44, on by default since 2.46, so an engine without the switch does not have the call either. The scenario is `a_view_transition_leaves_the_app_whole`.

**macOS (WKWebView).** Each page has a web process of its own. Measured on GitHub's macOS 26 runner: while a page looped, the app's main thread stood still for 90 ms at most. What WebKit offers no public call for goes through private API, each looked for before it is used. The table says what happens where one is missing:

| Private API | What for | Where it is missing |
| --- | --- | --- |
| `-[WKWebView _killWebContentProcessAndResetState]`, else `_killWebContentProcess` | Ending the page's process | Refused: a looping page could not be stopped |
| `-[WKPreferences _setPeerConnectionEnabled:]` | WebRTC off | Refused |
| `-[WKWebView _webProcessIdentifier]` | Which process to measure | Refused |
| `_WKWebsiteDataStoreConfiguration`'s `setAllowsServerPreconnect:` and `-[WKWebsiteDataStore _initWithConfiguration:]` | Preconnect off | Refused |
| `+[WKPreferences _features]` and `-[WKPreferences _setEnabled:forFeature:]` | Canvases drawn in the page's own process | Ignored: they are drawn in the shared one, uncounted |
| `-[WKPreferences _setDNSPrefetchingEnabled:]` | Name prefetching off before Safari 18.4 | Ignored: the content rules do it from there on |

The proxy does not stop a page from reaching the Mac's own addresses, `127.0.0.1` among them: measured on macOS 26, with the policy and the content rules off. Those two are what holds there.

The proxy is public but starts at macOS 14, so pages with scripts are refused on macOS 13 and older, which the app itself still starts on. The proxy's functions are looked up while running: linked, they would keep the whole app from starting there. That is also why Wry's `mac-proxy` feature stays off.

**Windows (WebView2).** Each page has a browser process and a data folder of its own, and ending that process ends the page. The crate holds the process open from the start, so its number cannot come to mean another process; where Windows does not let it be ended, the app gets `Event::NotEnded`. Chromium connects for some requests before its policy drops them, so there the proxy is what keeps the connection in. A page can hand the app messages of any size it can build ([Messages](#messages)). WebView2 has no switch for fullscreen, which there fills only the page's own rectangle. No test sees a name lookup on Windows, and no release publishes a Windows build yet, so CI records the result there and does not block on it.

## The tests

`desktop/agent-page/tests/engine` opens the crate's own view on the real engine and looks for ways out. A scenario that lists protections to switch off runs again as `<name>::opened` without them, and there it must see every route it names, or it fails: a route that is not seen getting out when it may has not been tried at all. After a full run the routes without such a control are printed, with the reason. The switch is `open_without`, which exists only under the crate's `test-openings` feature; the crate's own dev-dependency turns that on, so a build of the app has no such function. `agent_page.rs` in the app fails to compile when an app is built for use with it on.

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
| Permissions | Held | Not tested | Not tested | No control |
| Fullscreen | Held | Held | Held | No switch |
| Clipboard, by a script | Not held for the middle-click one: a script can fill it by turning a focused box into a text field, or by changing what the user selected. Held for the other ways tried, and for the ordinary clipboard | Held | Held | Held |

Two pages not hearing each other held on all four and has no control anywhere. Pressing an address for another app (`mailto:`) leaves the page as it was; that no other app is started is not checked. macOS 14, the oldest a page opens on, is not checked: GitHub offers no such machine any more. macOS 15 was checked from a temporary commit; CI runs macOS 26. On macOS 15, 3 of about 160 test processes failed before a page was opened, because the test's own plain view did not answer within 20 or 60 seconds; the cause is not known.

```bash
DAD_PAGE_ENGINE_TESTS=1 cargo test -p agent-page --test engine
```

On Linux this runs several at once, in lanes: half as many as there are processors, and four at most. `DAD_PAGE_ENGINE_LANES` sets another number, and 1 runs them one after another. Each lane starts an X server of its own, with a key that only its own tests are given, so they share the clipboard, the selection, the keyboard and the screen with no other lane. It also has its own cache folder, where the content rules are compiled. A lane takes its next test once nothing that the last one started runs any more: each test has a process group of its own, and what is left of it is ended. If something cannot be stopped within ten seconds, the test fails and names it, the lane takes no more, and a test that no other lane takes is reported as `NOT RUN`, which makes the run fail. A scenario that keeps a processor busy or takes a lot of memory is marked `.greedy()` in `SCENARIOS`, and no two of those run at once. **On macOS and Windows they run one at a time**, as there is one clipboard and one screen, where a window covers another. In CI, WebView2 has a job of its own, `page-view-windows`, so that `build-windows` does not wait for it.

nextest starts each scenario by itself, on the display you have, so give it `-j1`: the clipboard scenarios get in each other's way when they run at once.

Some scenarios take gigabytes when a protection fails, so run them under a limit, for example `systemd-run --user --scope -p MemoryMax=8G -p MemorySwapMax=0`. Under nextest, a run on Linux can leave a core file of a `WebKitWebProcess`: a page whose control leaves it running outlives the test, and ten seconds later WebKit aborts that process itself (`crashAfter10Seconds`, with `WebProcess didn't exit as expected after the UI process connection was closed` in the log).

Without the variable the scenarios are listed as ignored, so `cargo test-fast` neither needs a display nor puts windows on yours. `cargo test` needs `Xvfb` on Linux and no display; nextest needs one, so without it wrap that in `xvfb-run -a -s "-noreset"`. With the Nix WebKitGTK of the devbox shell, Xvfb also needs Mesa named: set `__EGL_VENDOR_LIBRARY_FILENAMES` to `50_mesa.json` of a Mesa from the same nixpkgs as `tauri-deps/flake.nix`, or the web process aborts on `Could not create default EGL display`.

On macOS a name lookup is heard by the test's own name server, for one made-up domain. macOS asks it once a file says so; without the file the scenarios whose control is a lookup fail as `::opened`:

```bash
printf 'nameserver 127.0.0.1\nport 53535\n' | sudo tee /etc/resolver/page-engine.example.com
```

To add a scenario, write a function in `scenarios.rs` that returns what it saw get out, and list it in `SCENARIOS` with what must be off and everything it must then see, and with `.greedy()` if it loops, floods or takes memory. Where one protection hides a hole in another, the scenario keeps the hiding one off in both runs, as `requests` does with the proxy. A press or a copy goes through the window system or the engine's own command (`agent_page::probe`), so the engine takes it for the user's. These replace what is on your clipboard.

The scenarios that draw with the libraries read them from `desktop/node_modules`, so run `pnpm install --frozen-lockfile` in `desktop/` first.

The app's side is under test in `desktop/src/lib/agent-page*.test.ts` and `desktop/src/components/agent-page-*.test.tsx`, the merge under a real policy in `desktop/e2e/agent-page.spec.ts`, and all of it together in the real window, on Linux, in `desktop/driver/agent-page.test.ts`.
