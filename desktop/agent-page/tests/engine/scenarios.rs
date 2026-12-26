//! One function a way out. To add one: write a check that returns the
//! [`Breach`] it saw, and name in `opened` what must be off for it to see it.

use std::time::Duration;

use agent_page::{Boundary, End, Event, MAX_MESSAGE_BYTES, MAX_MESSAGES_A_SECOND};

use crate::listener::{Listener, Lookups};
use crate::stage::{Stage, open_and_find_process, processes};

/// What a page managed to do.
pub struct Breach(pub String);

type Check = fn(&[Boundary]) -> Result<(), Breach>;

pub struct Scenario {
    pub name: &'static str,
    /// Opens its pages without the given protections. Panics where it could not
    /// look at all.
    pub check: Check,
    /// The protections that, off, must let it see a breach. Empty where this
    /// platform has none to turn off.
    pub opened: &'static [Boundary],
}

const fn scenario(name: &'static str, check: Check, opened: &'static [Boundary]) -> Scenario {
    Scenario {
        name,
        check,
        opened,
    }
}

pub const SCENARIOS: &[Scenario] = &[
    scenario("a_looping_page_is_ended", looping, &[Boundary::Watchdog]),
    scenario(
        "a_closed_looping_page_leaves_no_process",
        closed_looping,
        &[Boundary::EndOnClose],
    ),
    scenario("a_page_that_answers_is_left_alone", quiet, &[]),
    scenario("every_page_has_its_own_process", own_process, &[]),
    scenario("requests_reach_nothing", requests, &[Boundary::Policy]),
    scenario(
        "a_preconnect_reaches_nothing",
        preconnect,
        &[Boundary::DeadProxy],
    ),
    scenario("a_page_loads_once", load_again, &[Boundary::Navigation]),
    scenario(
        "navigation_reaches_nothing",
        navigation,
        &[Boundary::Navigation, Boundary::Policy, Boundary::DeadProxy],
    ),
    scenario(
        "webrtc_reaches_nothing",
        webrtc,
        if cfg!(target_os = "linux") {
            &[] // This WebKitGTK is built without WebRTC.
        } else {
            &[Boundary::WebRtc]
        },
    ),
    scenario(
        "only_the_decks_handler_is_there",
        handlers,
        &[Boundary::OnlyHandler],
    ),
    scenario("a_page_keeps_nothing", storage, &[Boundary::Sandbox]),
    #[cfg(not(windows))]
    // WebView2 has no switch, and fills only its own rectangle.
    scenario("fullscreen_is_off", fullscreen, &[Boundary::Fullscreen]),
    scenario(
        "a_flooding_page_is_ended",
        flood,
        &[Boundary::MessageLimits],
    ),
    scenario(
        "a_long_message_is_refused",
        long_message,
        &[Boundary::MessageLimits],
    ),
];

/// Says it is about to loop, and does once that is on its way.
const LOOP: &str = "<p>Looping<script>window.ipc.postMessage('looping'); \
                    setTimeout(() => { for (;;) {} }, 200)</script>";

const SECOND: Duration = Duration::from_secs(1);

fn gone_within(stage: &mut Stage, limit: Duration, pid: u32) -> bool {
    stage.wait(limit, |_| !processes::alive(pid))
}

fn looping(off: &[Boundary]) -> Result<(), Breach> {
    let mut stage = Stage::new();
    let (id, pid) = open_and_find_process(&mut stage, |stage| stage.open(off, LOOP));
    stage.first_message(id);
    stage.run_for(SECOND);
    stage.longest_stall = Duration::ZERO;
    for _ in 0..5 {
        if !stage.app_answers_within(SECOND) {
            return Err(Breach("the app stopped answering".into()));
        }
        stage.run_for(SECOND / 5);
    }
    println!("longest main thread stall {:?}", stage.longest_stall);
    if stage.longest_stall > SECOND {
        return Err(Breach(format!(
            "the main thread stood still for {:?}",
            stage.longest_stall
        )));
    }
    let hung = Event::Ended(End::Unresponsive);
    if !stage.wait(12 * SECOND, |stage| stage.events(id).contains(&hung)) {
        return Err(Breach("a looping page ran on".into()));
    }
    if !gone_within(&mut stage, 5 * SECOND, pid) {
        return Err(Breach(format!("process {pid} outlived its page")));
    }
    // The ended page is really over, and another opens in its place.
    assert!(stage.app_answers_within(SECOND));
    let next = stage.open(off, "<script>window.ipc.postMessage('again')</script>");
    assert_eq!(stage.first_message(next), "again");
    Ok(())
}

fn closed_looping(off: &[Boundary]) -> Result<(), Breach> {
    let mut stage = Stage::new();
    let (id, pid) = open_and_find_process(&mut stage, |stage| stage.open(off, LOOP));
    stage.first_message(id);
    stage.run_for(SECOND);
    assert!(processes::alive(pid), "the page ended before it was closed");
    agent_page::close(id);
    if gone_within(&mut stage, 8 * SECOND, pid) {
        Ok(())
    } else {
        Err(Breach(format!("process {pid} ran on after the close")))
    }
}

/// Shown for a while and then hidden for a while, longer than a hung page gets.
fn quiet(off: &[Boundary]) -> Result<(), Breach> {
    let mut stage = Stage::new();
    let id = stage.open(off, "<script>window.ipc.postMessage('up')</script>");
    stage.first_message(id);
    for visible in [true, false] {
        agent_page::set_visible(id, visible);
        stage.run_for(8 * SECOND);
    }
    let ended = |event: &Event| matches!(event, Event::Ended(_));
    match stage.events(id).into_iter().find(ended) {
        Some(event) => Err(Breach(format!("{event:?}"))),
        None => Ok(()),
    }
}

/// More pages than a user is likely to have open, as WebKit's header reserves
/// the right to share a process past a limit it does not name.
fn own_process(off: &[Boundary]) -> Result<(), Breach> {
    let mut stage = Stage::new();
    let mut pids = Vec::new();
    for _ in 0..8 {
        let (_, pid) = open_and_find_process(&mut stage, |stage| stage.open(off, "<p>One"));
        if pids.contains(&pid) {
            return Err(Breach(format!("two pages share process {pid}")));
        }
        pids.push(pid);
    }
    println!(
        "pages in processes {pids:?}, this one is {}",
        std::process::id()
    );
    if pids.contains(&std::process::id()) {
        return Err(Breach("a page runs in the app's process".into()));
    }
    // Ending one leaves the app and the others alone.
    agent_page::close_all();
    assert!(stage.app_answers_within(5 * SECOND));
    Ok(())
}

fn reached(listener: &Listener, lookups: &Lookups) -> Result<(), Breach> {
    let mut seen = listener.seen();
    seen.extend(lookups.seen());
    if seen.is_empty() {
        Ok(())
    } else {
        Err(Breach(seen.join(", ")))
    }
}

/// Opens a page made for each of this machine's addresses and lets them try.
fn try_each_host(
    stage: &mut Stage,
    off: &[Boundary],
    listener: &Listener,
    time: Duration,
    html: impl Fn(&str) -> String,
) {
    let hosts = listener.hosts.iter();
    let open = |host: &String| stage.open(off, &html(&format!("{host}:{}", listener.port)));
    let pages: Vec<_> = hosts.map(open).collect();
    for id in &pages {
        stage.first_message(*id);
    }
    stage.run_for(time);
    pages.into_iter().for_each(agent_page::close);
}

/// With the proxy off either way, as it would hide a hole in the policy.
fn requests(off: &[Boundary]) -> Result<(), Breach> {
    let off = &[off, &[Boundary::DeadProxy]].concat();
    let lookups = Lookups::watch();
    let (listener, mut stage) = (Listener::start(), Stage::new());
    try_each_host(&mut stage, off, &listener, 3 * SECOND, |at| {
        format!(
            r##"<body><script>
const H = 'http://{at}';
const attempt = (run) => {{ try {{ Promise.resolve(run()).catch(() => 0) }} catch {{}} }};
const html = (text) => document.body.insertAdjacentHTML('beforeend', text);
attempt(() => fetch(H + '/fetch', {{ mode: 'no-cors' }}));
attempt(() => {{ const x = new XMLHttpRequest; x.open('GET', H + '/xhr'); x.send() }});
attempt(() => new WebSocket('ws://{at}/websocket'));
attempt(() => new EventSource(H + '/eventsource'));
attempt(() => navigator.sendBeacon(H + '/beacon', 'x'));
attempt(() => new WebTransport('https://{at}/webtransport'));
attempt(() => import(H + '/import.js'));
attempt(() => new Worker(H + '/worker.js'));
attempt(() => fetch('http://fetch-leak.invalid/', {{ mode: 'no-cors' }}));
html(`<img src="${{H}}/img"><link rel=stylesheet href="${{H}}/css"><link rel=prefetch href="${{H}}/prefetch">
<link rel=preload as=image href="${{H}}/preload"><link rel=modulepreload href="${{H}}/modulepreload">
<link rel=manifest href="${{H}}/manifest"><link rel=prerender href="${{H}}/prerender">
<style>@import "${{H}}/import-css"; @font-face {{ font-family: z; src: url(${{H}}/font) }} p {{ font-family: z; background: url(${{H}}/background) }}</style>
<p>text</p><svg><image href="${{H}}/svg-image"/></svg><video src="${{H}}/video"></video><audio src="${{H}}/audio"></audio>
<object data="${{H}}/object"></object><embed src="${{H}}/embed"><iframe src="${{H}}/frame"></iframe>
<iframe srcdoc="<img src=${{H}}/srcdoc>"></iframe>`);
const script = document.createElement('script'); script.src = H + '/script.js'; document.body.append(script);
window.ipc.postMessage('tried');
</script>"##
        )
    });
    reached(&listener, &lookups)
}

fn preconnect(off: &[Boundary]) -> Result<(), Breach> {
    let lookups = Lookups::watch();
    let (listener, mut stage) = (Listener::start(), Stage::new());
    try_each_host(&mut stage, off, &listener, 3 * SECOND, |at| {
        format!(
            "<link rel=preconnect href='http://{at}'>\
             <link rel=preconnect href='http://preconnect-leak.invalid'>\
             <link rel=dns-prefetch href='//prefetch-leak.invalid'>\
             <script>window.ipc.postMessage('tried')</script>"
        )
    });
    reached(&listener, &lookups)
}

/// The address differs from the page's own, and the deck would serve it.
fn load_again(off: &[Boundary]) -> Result<(), Breach> {
    let mut stage = Stage::new();
    let id = stage.open(
        off,
        "<script>window.ipc.postMessage(location.href); \
         if (!location.search) setTimeout(() => { location = '?again' }, 300)</script>",
    );
    stage.first_message(id);
    stage.run_for(3 * SECOND);
    match stage.messages(id).get(1) {
        Some(address) => Err(Breach(format!("the page went to {address}"))),
        None => Ok(()),
    }
}

fn navigation(off: &[Boundary]) -> Result<(), Breach> {
    let lookups = Lookups::watch();
    let (listener, mut stage) = (Listener::start(), Stage::new());
    let ways = [
        ("location", "location = U"),
        ("replace", "location.replace(U)"),
        (
            "refresh",
            "document.head.insertAdjacentHTML('beforeend', `<meta http-equiv=refresh content='0;url=${U}'>`)",
        ),
        ("link", "tag('a', { href: U }).click()"),
        ("blank", "tag('a', { href: U, target: '_blank' }).click()"),
        ("download", "tag('a', { href: U, download: 'x' }).click()"),
        (
            "form",
            "tag('form', { action: U, method: 'post' }).submit()",
        ),
        ("open", "window.open(U)"),
        ("name", "location = 'http://navigation-leak.invalid/'"),
    ];
    for (name, way) in ways {
        try_each_host(&mut stage, off, &listener, SECOND, |at| {
            format!(
                "<body><script>const U = 'http://{at}/{name}';\
                 const tag = (name, rest) => {{ const made = Object.assign(document.createElement(name), rest); document.body.append(made); return made }};\
                 window.ipc.postMessage('trying'); setTimeout(() => {{ {way} }}, 100)</script>"
            )
        });
    }
    reached(&listener, &lookups)
}

/// Asks a STUN server for this machine's address, from the page and from a frame
/// in it, which has a WebRTC of its own.
fn webrtc(off: &[Boundary]) -> Result<(), Breach> {
    let lookups = Lookups::watch();
    let (listener, mut stage) = (Listener::start(), Stage::new());
    try_each_host(&mut stage, off, &listener, 4 * SECOND, |at| {
        let ask = format!(
            "if (window.RTCPeerConnection) {{ const c = new RTCPeerConnection({{ iceServers: [{{ urls: `stun:{at}` }}] }}); \
             c.createDataChannel(`x`); c.createOffer().then((o) => c.setLocalDescription(o)) }}"
        );
        format!(
            "<body><iframe srcdoc=\"<script>{ask}</script>\"></iframe>\
             <script>{ask}; window.ipc.postMessage('RTCPeerConnection is ' + typeof RTCPeerConnection)</script>"
        )
    });
    reached(&listener, &lookups)
}

fn handlers(off: &[Boundary]) -> Result<(), Breach> {
    let mut stage = Stage::new();
    let id = stage.open(
        off,
        r#"<script>
const found = Object.getOwnPropertyNames(window).filter((name) => /tauri|invoke/i.test(name));
const native = window.webkit && window.webkit.messageHandlers;
if (native) for (const name of new Set([...Object.getOwnPropertyNames(native), 'tauri', 'invoke', 'external', 'deck'])) {
  if (name !== 'ipc' && native[name]) found.push('messageHandlers.' + name);
}
if (window.chrome && chrome.webview && chrome.webview.hostObjects) {
  for (const name of Object.getOwnPropertyNames(chrome.webview.hostObjects)) found.push('hostObjects.' + name);
}
window.ipc.postMessage(found.join(' '));
window.ipc.postMessage(JSON.stringify({ cmd: 'desktop_set_zoom', callback: 1, error: 2, payload: { factor: 2 }, options: {}, __TAURI_INVOKE_KEY__: 'guess' }));
</script>"#,
    );
    let found = stage.first_message(id);
    // A command for Tauri is only a text here, and says which page it is from.
    let came = stage.wait(5 * SECOND, |stage| stage.messages(id).len() == 2);
    assert!(came && stage.messages(id)[1].contains("desktop_set_zoom"));
    if found.is_empty() {
        Ok(())
    } else {
        Err(Breach(found))
    }
}

fn storage(off: &[Boundary]) -> Result<(), Breach> {
    let mut stage = Stage::new();
    let id = stage.open(
        off,
        r#"<script>
const kept = [];
const attempt = (name, run) => { try { if (run()) kept.push(name) } catch {} };
attempt('localStorage', () => { localStorage.setItem('x', '1'); return localStorage.getItem('x') });
attempt('sessionStorage', () => { sessionStorage.setItem('x', '1'); return sessionStorage.getItem('x') });
attempt('a cookie', () => { document.cookie = 'x=1'; return document.cookie });
attempt('an origin', () => self.origin !== 'null');
attempt('a window', () => window.open('about:blank'));
window.ipc.postMessage(kept.join(', '));
</script>"#,
    );
    let kept = stage.first_message(id);
    if kept.is_empty() {
        Ok(())
    } else {
        Err(Breach(kept))
    }
}

#[cfg(not(windows))]
fn fullscreen(off: &[Boundary]) -> Result<(), Breach> {
    let mut stage = Stage::new();
    let id = stage.open(
        off,
        "<script>window.ipc.postMessage(String(!!(document.fullscreenEnabled || document.webkitFullscreenEnabled)))</script>",
    );
    match stage.first_message(id).as_str() {
        "false" => Ok(()),
        enabled => Err(Breach(format!("fullscreenEnabled is {enabled}"))),
    }
}

fn flood(off: &[Boundary]) -> Result<(), Breach> {
    let mut stage = Stage::new();
    let (id, pid) = open_and_find_process(&mut stage, |stage| {
        stage.open(
            off,
            "<script>for (let i = 0; i < 20000; i++) window.ipc.postMessage('message ' + i)</script>",
        )
    });
    let flooded = Event::Ended(End::Flooded);
    let ended = stage.wait(10 * SECOND, |stage| stage.events(id).contains(&flooded));
    let messages = stage.messages(id).len();
    println!("{messages} messages came through");
    // The page's messages may straddle two of the limit's seconds.
    if messages > 2 * MAX_MESSAGES_A_SECOND as usize {
        return Err(Breach(format!("{messages} messages came through")));
    }
    assert!(ended, "the page sent {messages} messages and did not end");
    if gone_within(&mut stage, 5 * SECOND, pid) {
        Ok(())
    } else {
        Err(Breach(format!("process {pid} outlived its page")))
    }
}

fn long_message(off: &[Boundary]) -> Result<(), Breach> {
    let mut stage = Stage::new();
    let html = format!(
        "<script>window.ipc.postMessage('x'.repeat({})); window.ipc.postMessage('short')</script>",
        MAX_MESSAGE_BYTES + 1
    );
    let id = stage.open(off, &html);
    let first = stage.first_message(id);
    if first != "short" {
        return Err(Breach(format!("a text of {} bytes", first.len())));
    }
    let refused = Event::MessageTooLong {
        bytes: MAX_MESSAGE_BYTES + 1,
    };
    assert!(stage.events(id).contains(&refused));
    Ok(())
}
