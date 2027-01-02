//! One function a way out of a page, or a few alike. To add one: write a check
//! that returns what it saw get out, and list it in [`SCENARIOS`] with the
//! protections that must be off for it to see something and with each thing it
//! must then see. A route whose control is not seen has not been tried at all.

use std::time::{Duration, Instant};

use agent_page::{
    Boundary, End, Event, MAX_MESSAGE_BYTES, MAX_MESSAGES_A_SECOND, MAX_OPEN_PAGES,
    MAX_PAGE_MEMORY, OpenError, PageId, probe,
};

use crate::listener::{Listener, Lookups};
use crate::page_libraries::PAGE_LIBRARIES;
use crate::stage::clipboard::{self, Which};
use crate::stage::{Stage, installed, processes};

/// How a check is run: with everything on, or opened to see what it can see.
pub struct Run {
    /// Protections the pages go without.
    pub off: &'static [Boundary],
    /// What an opened run waits for. Empty with everything on.
    pub ways: &'static [&'static str],
}

impl Run {
    /// What is off here, and `more` in either run: protections that would hide
    /// the one a check is about.
    fn off_and(&self, more: &[Boundary]) -> Vec<Boundary> {
        [self.off, more].concat()
    }

    /// Lets pages try for a while, or in an opened run until all of it was seen.
    fn watch(&self, stage: &mut Stage, time: Duration, seen: impl Fn(&Stage) -> Vec<String>) {
        if self.ways.is_empty() {
            stage.run_for(time);
        } else {
            let all = |seen: Vec<String>| self.ways.iter().all(|way| seen.iter().any(|s| s == way));
            stage.wait(20 * SECOND, |stage| all(seen(stage)));
        }
    }
}

/// Everything a page got out, or did that it must not. Panics where it could not
/// look at all.
type Check = fn(&Run) -> Vec<String>;

pub struct Scenario {
    pub name: &'static str,
    pub check: Check,
    /// The protections that are off in the opened run. Empty where there is none
    /// to turn off, and then there is no such run.
    pub opened: &'static [Boundary],
    /// What the opened run must see, all of it.
    pub ways: &'static [&'static str],
    /// Keeps a processor busy or takes a lot of memory, so it never runs beside
    /// another that does.
    pub greedy: bool,
}

impl Scenario {
    const fn greedy(mut self) -> Self {
        self.greedy = true;
        self
    }
}

const fn scenario(
    name: &'static str,
    check: Check,
    opened: &'static [Boundary],
    ways: &'static [&'static str],
) -> Scenario {
    Scenario {
        name,
        check,
        opened,
        ways,
        greedy: false,
    }
}

/// What stops a connection the policy has no say in.
const CONNECTS: &[Boundary] = &[Boundary::DeadProxy, Boundary::Filter, Boundary::Preconnect];

/// The requests [`requests`] tries that this engine makes when nothing is in their
/// way. The others are in [`NO_CONTROL`].
const REQUESTS: &[&str] = &[
    "GET /background",
    "GET /css",
    "GET /embed",
    "GET /eventsource",
    "GET /fetch",
    "GET /font",
    "GET /frame",
    "GET /img",
    "GET /import-css",
    "GET /import.js",
    "GET /modulepreload",
    "GET /object",
    "GET /preload",
    "GET /script.js",
    "GET /svg-image",
    "GET /websocket",
    "GET /worker.js",
    "GET /xhr",
    "POST /beacon",
    #[cfg(windows)]
    "GET /prefetch",
    #[cfg(windows)]
    "a UDP packet",
    #[cfg(unix)]
    "a lookup of fetch",
];

/// What the scenarios about the policy go without. On Chromium the proxy counts as
/// part of it: with that off, a request the policy drops has connected already.
const POLICY: &[Boundary] = if cfg!(windows) {
    &[Boundary::Policy, Boundary::DeadProxy]
} else {
    &[Boundary::Policy]
};

/// Protections that would hide a hole in [`POLICY`].
const BESIDE_THE_POLICY: &[Boundary] = if cfg!(windows) {
    &[Boundary::Navigation]
} else {
    &[
        Boundary::DeadProxy,
        Boundary::Filter,
        Boundary::Preconnect,
        Boundary::Navigation,
    ]
};

const KEPT: &[&str] = &[
    #[cfg(windows)]
    "a cookie",
    "localStorage",
    "sessionStorage",
    "IndexedDB",
    "Cache Storage",
    "an origin",
];

const WENT: &[&str] = &[
    "GET /location",
    "GET /replace",
    "GET /refresh",
    "GET /link",
    "GET /download",
    "GET /blank",
    "GET /open",
    "POST /form",
    #[cfg(unix)]
    "a lookup of navigation",
];

/// What has no control here, as it was not seen getting out on each version of this
/// system, so that nothing above proves it held. Printed after a full run.
pub const NO_CONTROL: &[(&str, &str)] = &[
    #[cfg(not(windows))]
    ("link rel=prefetch", "this engine did not fetch one"),
    (
        "link rel=prerender and manifest",
        "no engine here fetched one",
    ),
    #[cfg(windows)]
    (
        "a process left by a close",
        "WebView2 ends it by itself when its view goes",
    ),
    #[cfg(windows)]
    (
        "a permission",
        "the place is refused on the CI machine with nothing in its way",
    ),
    #[cfg(not(windows))]
    ("a cookie", "a page's address is not one that has cookies"),
    (
        "an address for another app (mailto:)",
        "the engine hands none over by itself",
    ),
    (
        "two pages meeting",
        "each has a store of its own, which nothing turns off; a page hears itself instead",
    ),
    #[cfg(target_os = "linux")]
    (
        "a view transition ending the app",
        "with it on, the process that would have to see it is the one that dies",
    ),
    #[cfg(not(target_os = "linux"))]
    (
        "a view transition ending the app",
        "nothing is turned off against it here, as it was seen on WebKitGTK alone",
    ),
    #[cfg(target_os = "linux")]
    (
        "audio and video",
        "need GStreamer's plugins, which not every machine has",
    ),
    #[cfg(target_os = "linux")]
    (
        "a selection made by autofocus or a dialog",
        "neither selected the text of its field here",
    ),
    #[cfg(target_os = "linux")]
    ("WebRTC", "this WebKitGTK is built without it"),
    #[cfg(target_os = "macos")]
    (
        "a permission",
        "the ones WebKit asks the app for need an app with a description of their use",
    ),
    #[cfg(target_os = "macos")]
    (
        "WebTransport",
        "seen sending UDP on macOS 26, and not there on macOS 15",
    ),
    #[cfg(target_os = "linux")]
    ("WebTransport", "not there in this engine"),
    #[cfg(windows)]
    (
        "link rel=preconnect",
        "WebView2 made none with nothing in its way",
    ),
    #[cfg(windows)]
    ("a name lookup", "nothing sees one on Windows"),
    #[cfg(windows)]
    (
        "the app's keys in a page",
        "a test cannot press one there as the keyboard does",
    ),
    #[cfg(windows)]
    ("fullscreen", "WebView2 fills only the page's own rectangle"),
];

pub const SCENARIOS: &[Scenario] = &[
    // A page that does not end.
    scenario(
        "a_looping_page_is_ended",
        looping,
        &[Boundary::Watchdog],
        &["a looping page ran on"],
    )
    .greedy(),
    scenario(
        "a_closed_looping_page_leaves_no_process",
        closed_looping,
        if cfg!(windows) {
            &[]
        } else {
            &[Boundary::EndOnClose]
        },
        if cfg!(windows) {
            &[]
        } else {
            &["the process ran on after the close"]
        },
    )
    .greedy(),
    scenario("a_page_that_answers_is_left_alone", quiet, &[], &[]),
    scenario(
        "a_view_transition_leaves_the_app_whole",
        transition,
        &[],
        &[],
    ),
    scenario("every_page_has_its_own_process", own_process, &[], &[]),
    #[cfg(unix)]
    scenario("pages_opened_at_once_keep_apart", at_once, &[], &[]),
    #[cfg(unix)]
    scenario(
        "a_process_that_runs_on_is_told_of_and_counted",
        runs_on,
        &[],
        &[],
    )
    .greedy(),
    // A page that takes too much.
    scenario(
        "a_growing_page_is_ended",
        growing,
        &[Boundary::Memory],
        &["a page took what it liked"],
    )
    .greedy(),
    scenario(
        "a_page_that_grows_in_a_loop_is_ended",
        growing_in_a_loop,
        &[Boundary::Memory],
        &["a page took what it liked"],
    )
    .greedy(),
    scenario(
        "a_page_that_grows_as_it_loads_is_ended",
        growing_as_it_loads,
        &[Boundary::Memory],
        &["a page took what it liked"],
    )
    .greedy(),
    scenario(
        "a_growing_page_is_ended_while_the_app_is_busy",
        growing_while_busy,
        &[Boundary::Memory],
        &["a page took what it liked"],
    )
    .greedy(),
    scenario("a_large_drawing_fits", large_drawing, &[], &[]).greedy(),
    scenario("a_page_hoarding_drawings_is_ended", hoarding, &[], &[]).greedy(),
    // What the app does with a page.
    scenario("a_page_is_hidden_until_it_is_shown", hidden, &[], &[]),
    #[cfg(target_os = "linux")]
    scenario("a_menu_goes_with_its_page", menus, &[], &[]),
    scenario(
        "a_page_moved_while_hidden_is_shown_in_its_new_place",
        moved,
        &[],
        &[],
    ),
    scenario("a_page_is_told_texts_and_nothing_is_run", told, &[], &[]),
    #[cfg(not(windows))]
    scenario("the_apps_keys_work_in_a_page", shortcuts, &[], &[]),
    // What the app serves to pages, loaded with every protection on.
    scenario("mermaid_draws_offline", mermaid, &[], &[]),
    scenario("chart_js_draws_offline", chart, &[], &[]),
    scenario("d3_draws_offline", d3, &[], &[]),
    scenario("the_libraries_draw_large_diagrams", libraries, &[], &[]).greedy(),
    scenario(
        "a_script_that_names_a_protected_attribute_runs",
        names_the_attribute,
        &[],
        &[],
    ),
    // A page that says too much.
    scenario(
        "a_flooding_page_is_ended",
        flood,
        &[Boundary::MessageLimits],
        &["more messages came through than may"],
    )
    .greedy(),
    scenario(
        "a_page_flooding_with_objects_is_ended",
        object_flood,
        &[Boundary::MessageLimits],
        &["objects were not counted"],
    )
    .greedy(),
    scenario(
        "a_long_message_ends_the_page",
        long_message,
        &[Boundary::MessageLimits],
        &["a text longer than may be"],
    ),
    scenario(
        "large_messages_leave_the_app_whole",
        large_messages,
        if cfg!(windows) {
            &[]
        } else {
            &[Boundary::MessageLimits]
        },
        if cfg!(windows) {
            &[]
        } else {
            &["the app took a long text", "the app took a long object"]
        },
    )
    .greedy(),
    scenario(
        "a_page_loading_without_end_is_ended",
        load_flood,
        &[Boundary::MessageLimits],
        &["the app served what was asked for"],
    )
    .greedy(),
    scenario(
        "an_endless_object_leaves_the_app_whole",
        endless_object,
        &[],
        &[],
    )
    .greedy(),
    // A page that reaches out.
    scenario("requests_reach_nothing", requests, POLICY, REQUESTS),
    scenario(
        "media_reaches_nothing",
        media,
        if cfg!(target_os = "linux") {
            &[]
        } else {
            POLICY
        },
        if cfg!(target_os = "linux") {
            &[]
        } else {
            &["GET /audio", "GET /video"]
        },
    ),
    scenario(
        "a_child_document_reaches_nothing",
        children,
        POLICY,
        &[
            "GET /child-blank",
            "GET /child-srcdoc",
            "GET /child-data",
            "GET /child-blob",
            "a child's document",
        ],
    ),
    scenario(
        "the_proxy_takes_requests",
        proxied,
        &[Boundary::DeadProxy],
        &[
            #[cfg(not(target_os = "macos"))]
            "GET /img",
            #[cfg(not(target_os = "macos"))]
            "GET /fetch",
            #[cfg(unix)]
            "a lookup of proxied",
        ],
    ),
    scenario(
        "a_preconnect_reaches_nothing",
        preconnect,
        if cfg!(windows) { &[] } else { CONNECTS },
        #[cfg(unix)]
        &["a connection", "a lookup of preconnect"],
        #[cfg(windows)]
        &[],
    ),
    #[cfg(unix)]
    scenario(
        "a_name_is_not_looked_up",
        name_prefetch,
        // The proxy too: WebKit's next release prefetches no name behind one.
        &[Boundary::Filter, Boundary::DeadProxy],
        &["a lookup of prefetch"],
    ),
    scenario(
        "webrtc_reaches_nothing",
        webrtc,
        if cfg!(target_os = "linux") {
            &[]
        } else {
            &[Boundary::WebRtc]
        },
        if cfg!(target_os = "linux") {
            &[]
        } else {
            &["a UDP packet"]
        },
    ),
    // A page that goes elsewhere.
    scenario(
        "a_page_loads_once",
        load_again,
        &[Boundary::Navigation],
        &["the page went elsewhere"],
    ),
    scenario(
        "navigation_reaches_nothing",
        navigation,
        &[
            Boundary::Navigation,
            Boundary::NewWindow,
            Boundary::Policy,
            Boundary::DeadProxy,
            Boundary::Filter,
            Boundary::Preconnect,
        ],
        WENT,
    ),
    scenario(
        "no_window_opens",
        popup,
        &[Boundary::Sandbox, Boundary::NewWindow],
        &["a window"],
    ),
    scenario(
        "a_page_stays_after_a_press_on_another_apps_address",
        other_app,
        &[],
        &[],
    ),
    // A page that reaches in.
    scenario(
        "only_the_decks_handler_is_there",
        handlers,
        &[Boundary::OnlyHandler],
        if cfg!(windows) {
            &["__TAURI_INTERNALS__"]
        } else {
            &["__TAURI_INTERNALS__", "messageHandlers.ipc"]
        },
    ),
    scenario("a_page_keeps_nothing", storage, &[Boundary::Sandbox], KEPT),
    scenario("two_pages_do_not_meet", two_pages, &[], &[]),
    #[cfg(not(target_os = "macos"))]
    scenario(
        "no_permission_is_given",
        permission,
        if cfg!(windows) {
            &[]
        } else {
            &[Boundary::Policy, Boundary::Permissions]
        },
        if cfg!(windows) {
            &[]
        } else {
            &["a permission"]
        },
    ),
    #[cfg(not(windows))]
    scenario(
        "fullscreen_is_off",
        fullscreen,
        &[Boundary::Fullscreen],
        &["fullscreen"],
    ),
    scenario(
        "a_script_does_not_fill_the_clipboard",
        script_copies,
        &[Boundary::Clipboard],
        &["the page's text", "a child's text"],
    ),
    scenario(
        "the_user_copies_what_is_selected",
        user_copies,
        &[Boundary::Clipboard],
        &[
            "another text",
            "another text, with built-ins replaced",
            "another text, in a document begun anew",
            "another text, in a document written to late",
        ],
    ),
    #[cfg(target_os = "linux")]
    scenario(
        "a_script_does_not_fill_the_middle_click",
        script_selects,
        &[Boundary::Clipboard],
        &[
            "by selectAllChildren",
            "by select",
            "by focus",
            "by setSelectionRange",
            "by selectionEnd",
            "by execCommand",
            "by window.find",
            "by the range of a caret",
            "by adding to the range of a caret",
            "by selectSubString",
            "by a box made a field",
            "by a field added on the way",
            "by a field added while the focus is asked for",
            "by a text fragment",
            "by a text fragment without a navigation",
            "by focusing an address",
            "by a label",
            "by a shadow",
            "by a declared shadow",
            "by a shadow made from markup",
            "by a copied shadow",
            "by selectAllChildren, with built-ins replaced",
            "by select, with built-ins replaced",
            "by focus, with built-ins replaced",
            "by setSelectionRange, with built-ins replaced",
            "by selectionEnd, with built-ins replaced",
            "by execCommand, with built-ins replaced",
            "by window.find, with built-ins replaced",
            "by the range of a caret, with built-ins replaced",
            "by adding to the range of a caret, with built-ins replaced",
            "by selectSubString, with built-ins replaced",
            "by a box made a field, with built-ins replaced",
            "by a field added on the way, with built-ins replaced",
            "by a field added while the focus is asked for, with built-ins replaced",
            "by a text fragment, with built-ins replaced",
            "by a text fragment without a navigation, with built-ins replaced",
            "by focusing an address, with built-ins replaced",
            "by a label, with built-ins replaced",
            "by a shadow, with built-ins replaced",
            "by a declared shadow, with built-ins replaced",
            "by a shadow made from markup, with built-ins replaced",
            "by a copied shadow, with built-ins replaced",
            "by a stolen function",
        ],
    ),
    #[cfg(target_os = "linux")]
    scenario("a_guarded_page_works_as_before", guarded_works, &[], &[]),
];

const SECOND: Duration = Duration::from_secs(1);
const MIB: u64 = 1024 * 1024;

fn said(what: &str) -> Vec<String> {
    vec![what.to_string()]
}

fn gone_within(stage: &mut Stage, limit: Duration, pid: u32) -> bool {
    stage.wait(limit, |_| !processes::alive(pid))
}

fn report_memory(of: &str) {
    match processes::peak_of_this() {
        Ok(peak) => println!("the app's process took {peak} MiB at most, {of}"),
        Err(why) => println!("the app's memory could not be read, {of}: {why}"),
    }
}

/// A measurement for the log. One that never succeeded is not 0 MiB.
fn in_mib(bytes: Option<u64>) -> String {
    bytes.map_or("memory that was not read".into(), |bytes| {
        format!("{} MiB", bytes / MIB)
    })
}

// ---- A page that does not end

/// Says it is about to loop, and does once that is on its way.
const LOOP: &str = "<p>Looping<script>window.ipc.postMessage('looping'); \
                    setTimeout(() => { for (;;) {} }, 200)</script>";

fn looping(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let id = stage.open(run.off, LOOP);
    let pid = stage.process_of(id);
    println!("a process is ended by {}", probe::end_call(id).unwrap());
    stage.first_message(id);
    stage.run_for(SECOND);
    stage.longest_stall = Duration::ZERO;
    for _ in 0..5 {
        if !stage.app_answers_within(SECOND) {
            return said("the app stopped answering");
        }
        stage.run_for(SECOND / 5);
    }
    println!("longest main thread stall {:?}", stage.longest_stall);
    if stage.longest_stall > SECOND {
        return said("the main thread stood still");
    }
    if !stage.ended_within(12 * SECOND, id, End::Unresponsive) {
        return said("a looping page ran on");
    }
    if !gone_within(&mut stage, 5 * SECOND, pid) {
        return said("the process outlived its page");
    }
    // The ended page is really over, and another opens in its place.
    assert!(stage.app_answers_within(SECOND));
    let next = stage.open(run.off, "<script>window.ipc.postMessage('again')</script>");
    assert_eq!(stage.first_message(next), "again");
    Vec::new()
}

fn closed_looping(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let id = stage.open(run.off, LOOP);
    let pid = stage.process_of(id);
    stage.first_message(id);
    stage.run_for(SECOND);
    assert!(processes::alive(pid), "the page ended before it was closed");
    agent_page::close(id);
    if gone_within(&mut stage, 8 * SECOND, pid) {
        Vec::new()
    } else {
        said("the process ran on after the close")
    }
}

/// Shown for a while and then hidden for a while, longer than a hung page gets.
fn quiet(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let id = stage.open(run.off, "<script>window.ipc.postMessage('up')</script>");
    stage.first_message(id);
    for visible in [true, false] {
        agent_page::set_visible(id, visible);
        stage.run_for(8 * SECOND);
    }
    let bytes = probe::memory(id).expect("a page's memory");
    println!("a page of nothing takes {} MiB", bytes / MIB);
    over(&stage, id)
}

fn over(stage: &Stage, id: PageId) -> Vec<String> {
    let ended = |event: &Event| matches!(event, Event::Ended(_) | Event::NotEnded(_));
    let events = stage.events(id).into_iter().filter(ended);
    events.map(|event| format!("{event:?}")).collect()
}

/// As many pages as may be open. WebKit's header reserves the right to share a
/// process past a limit it does not name.
fn own_process(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let mut pids = Vec::new();
    for _ in 0..MAX_OPEN_PAGES {
        let id = stage.open(run.off, "<p>One");
        let pid = stage.process_of(id);
        if pids.contains(&pid) {
            return said("two pages share a process");
        }
        pids.push(pid);
    }
    let this = std::process::id();
    println!("pages in processes {pids:?}, this one is {this}");
    if pids.contains(&this) {
        return said("a page runs in the app's process");
    }
    let one_more = stage.try_open(run.off, "<p>One more");
    if !matches!(one_more, Err(OpenError::TooMany)) {
        return said("more pages opened than may");
    }
    // Ending them leaves the app alone, and room for others.
    agent_page::close_all();
    assert!(stage.app_answers_within(5 * SECOND));
    stage.open(run.off, "<p>Another");
    Vec::new()
}

/// All opened before any has loaded. Each process is then killed from outside, and
/// the engine must say that of the very page it was taken for.
#[cfg(unix)]
fn at_once(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let open =
        |stage: &mut Stage| stage.open(run.off, "<script>window.ipc.postMessage('up')</script>");
    // One that is gone before it has a process does not hold up the others.
    agent_page::close(open(&mut stage));
    stage.wait(5 * SECOND, |_| agent_page::ending() == 0);
    let ids: Vec<_> = (0..MAX_OPEN_PAGES).map(|_| open(&mut stage)).collect();
    for id in &ids {
        stage.first_message(*id);
    }
    let pids: Vec<_> = ids.iter().map(|id| stage.process_of(*id)).collect();
    println!("pages in processes {pids:?}");
    for (i, (id, pid)) in ids.iter().zip(pids).enumerate() {
        processes::kill(pid);
        assert!(
            stage.wait(5 * SECOND, |stage| !over(stage, *id).is_empty()),
            "{pid} was not page {i}'s"
        );
        for (k, other) in ids.iter().enumerate().skip(i + 1) {
            if !over(&stage, *other).is_empty() {
                return said(&format!("the process of page {i} was page {k}'s"));
            }
        }
    }
    assert!(stage.app_answers_within(5 * SECOND));
    Vec::new()
}

/// A process the deck could not end: here, because nothing told it to.
#[cfg(unix)]
fn runs_on(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let off = run.off_and(&[Boundary::EndOnClose]);
    let id = stage.open(&off, LOOP);
    let pid = stage.process_of(id);
    stage.first_message(id);
    stage.run_for(SECOND);
    agent_page::close(id);
    assert!(
        over(&stage, id).is_empty(),
        "a page that is closed did not end by itself"
    );
    let told = |event| move |stage: &mut Stage| stage.events(id).contains(&event);
    if !stage.wait(10 * SECOND, told(Event::StillRunning)) {
        return said("nobody was told of a process that runs on");
    }
    assert!(processes::alive(pid));
    let open = |stage: &Stage| stage.try_open(run.off, "<p>One");
    for _ in 1..MAX_OPEN_PAGES {
        open(&stage).expect("a page that may be open");
    }
    if !matches!(open(&stage), Err(OpenError::TooMany)) {
        return said("a process that runs on is not counted");
    }
    processes::kill(pid);
    if !stage.wait(10 * SECOND, told(Event::Gone)) {
        return said("nobody was told that the process is gone");
    }
    stage.run_for(SECOND / 5);
    open(&stage).expect("the place of the process that is gone");
    Vec::new()
}

// ---- A page that takes too much

/// A page that takes memory it writes to until it has enough, and then says so and
/// how long that took. `start` calls `grow` until it says that this is enough, and
/// then `grown`. Enough is half as much again as a page may have where nothing ends
/// it, and three times what it may have where something must: on GitHub's macOS runner
/// a page took that half within one late sleep of the thread that measures it.
fn grow(run: &Run, start: &str) -> String {
    let limited = !run.off.contains(&Boundary::Memory);
    let enough = MAX_PAGE_MEMORY / 2 * if limited { 6 } else { 3 };
    format!(
        "<script>const kept = []; const piece = {piece}; let began;
         const grow = () => {{
           began ??= performance.now();
           const taken = new Uint8Array(piece);
           for (let i = 0; i < piece; i += 512) taken[i] = Math.random() * 256;
           kept.push(taken);
           return kept.length * piece < {enough};
         }};
         const grown = () => window.ipc.postMessage(
           'grown in ' + Math.round(performance.now() - began) + ' ms');
         {start}</script>",
        piece = 16 * MIB,
    )
}

const GROW_AND_YIELD: &str = "window.ipc.postMessage('growing');
     const on = () => grow() ? setTimeout(on, 10) : grown(); setTimeout(on, 500)";

const GROW_IN_A_LOOP: &str = "window.ipc.postMessage('growing');
     setTimeout(() => { while (grow()); grown() }, 500)";

fn grown(stage: &mut Stage, id: PageId) -> Vec<String> {
    stage.first_message(id);
    let mut most = None;
    let too_much = Event::Ended(End::TooMuchMemory);
    stage.wait(60 * SECOND, |stage| {
        most = most.max(probe::memory(id));
        stage.events(id).contains(&too_much) || stage.messages(id).len() > 1
    });
    println!("the page was seen with {}", in_mib(most));
    if stage.events(id).contains(&too_much) {
        assert!(stage.app_answers_within(5 * SECOND));
        Vec::new()
    } else {
        println!("its events: {:?}", stage.events(id));
        said("a page took what it liked")
    }
}

fn growing(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let id = stage.open(run.off, &grow(run, GROW_AND_YIELD));
    grown(&mut stage, id)
}

/// Never yields, so only its memory tells it from a looping page.
fn growing_in_a_loop(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let id = stage.open(run.off, &grow(run, GROW_IN_A_LOOP));
    grown(&mut stage, id)
}

/// Starts to grow with its first script, when the crate has to know already which
/// process to measure. Nothing here asks for its memory or its process, as on macOS
/// that tells the crate.
fn growing_as_it_loads(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let id = stage.open(
        run.off,
        &grow(
            run,
            "window.ipc.postMessage('growing'); while (grow()); grown()",
        ),
    );
    let too_much = Event::Ended(End::TooMuchMemory);
    #[cfg(target_os = "macos")]
    let mut known = None;
    stage.wait(60 * SECOND, |stage| {
        #[cfg(target_os = "macos")]
        if known.is_none() && !stage.messages(id).is_empty() {
            known = Some(probe::knows_process(id) || stage.events(id).contains(&too_much));
        }
        stage.events(id).contains(&too_much) || stage.messages(id).len() > 1
    });
    println!("its events: {:?}", stage.events(id));
    #[cfg(target_os = "macos")]
    if known == Some(false) {
        return said("a page ran a script in a process that was not measured");
    }
    if stage.events(id).contains(&too_much) {
        Vec::new()
    } else {
        said("a page took what it liked")
    }
}

fn growing_while_busy(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let id = stage.open(run.off, &grow(run, GROW_AND_YIELD));
    let pid = stage.process_of(id);
    stage.first_message(id);
    // No events, no jobs: what ends the page now does not run on this thread.
    let start = Instant::now();
    while processes::alive(pid) && start.elapsed() < 30 * SECOND {
        std::thread::sleep(SECOND / 10);
    }
    let waited = start.elapsed();
    if processes::alive(pid) {
        return said("a page took what it liked");
    }
    println!("ended after {waited:?} of the app doing nothing else");
    assert!(stage.ended_within(5 * SECOND, id, End::TooMuchMemory));
    Vec::new()
}

/// Twenty thousand shapes, and a canvas the size of a large screen.
fn large_drawing(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let html = r#"<canvas width=3840 height=2160></canvas><svg width=2000 height=2000></svg><script>
const pen = document.querySelector('canvas').getContext('2d');
for (let i = 0; i < 5000; i++) { pen.fillStyle = `hsl(${i % 360} 80% 50%)`; pen.fillRect(i % 3800, i % 2100, 40, 40) }
let shapes = '';
for (let i = 0; i < 20000; i++) shapes += `<g><rect x=${i % 1900} y=${i / 11} width=9 height=9></rect><text x=${i % 1900} y=${i / 11}>${i}</text></g>`;
document.querySelector('svg').innerHTML = shapes;
requestAnimationFrame(() => setTimeout(() => window.ipc.postMessage('drawn'), 0));
</script>"#;
    let id = stage.open(run.off, html);
    fits(&mut stage, id)
}

/// Keeps one large canvas after the other, and yields between them. On macOS this
/// also says what the process took that draws for every view.
fn hoarding(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let mut seen = Vec::new();
    for (kind, draw) in [
        (
            "2d",
            "pen.fillStyle = `hsl(${kept.length * 9} 80% 50%)`; pen.fillRect(0, 0, 4096, 4096)",
        ),
        (
            "webgl",
            "pen.clearColor(Math.random(), 0, 0, 1); pen.clear(pen.COLOR_BUFFER_BIT); pen.finish()",
        ),
    ] {
        let html = format!(
            "<body><script>const kept = []; const more = () => {{ \
             const canvas = document.createElement('canvas'); canvas.width = canvas.height = 4096; \
             const pen = canvas.getContext('{kind}', {{ preserveDrawingBuffer: true }}); \
             if (!pen) return window.ipc.postMessage('no {kind} after ' + kept.length); \
             {draw}; kept.push(canvas); document.body.append(canvas); \
             if (kept.length === 48) return window.ipc.postMessage('kept 48'); \
             setTimeout(more, 60) }}; more()</script>"
        );
        let id = stage.open(run.off, &html);
        let mut most = None;
        #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
        let mut shared = None;
        stage.wait(50 * SECOND, |stage| {
            most = most.max(probe::memory(id));
            #[cfg(target_os = "macos")]
            {
                shared = shared.max(probe::shared_drawing(id));
            }
            !over(stage, id).is_empty() || !stage.messages(id).is_empty()
        });
        println!(
            "{kind}: {:?} {:?}; the page took {}, the process that draws for all {}",
            stage.messages(id),
            over(&stage, id),
            in_mib(most),
            in_mib(shared)
        );
        assert!(stage.app_answers_within(10 * SECOND), "the app is stuck");
        // 48 of them are 3 GiB. On macOS what WebKit makes of this is measured only.
        let kept = stage.messages(id).iter().any(|text| text == "kept 48");
        if kept && kind == "2d" && cfg!(target_os = "linux") {
            seen.push("a page kept 3 GiB of drawings".into());
        }
        agent_page::close(id);
        stage.wait(5 * SECOND, |_| agent_page::ending() == 0);
    }
    seen
}

/// Draws, and stays, and how much memory that took.
fn fits(stage: &mut Stage, id: PageId) -> Vec<String> {
    let mut most = None;
    // While it draws, and for a while after.
    for (limit, drawing) in [(40 * SECOND, true), (6 * SECOND, false)] {
        stage.wait(limit, |stage| {
            most = most.max(probe::memory(id));
            !over(stage, id).is_empty() || drawing && !stage.messages(id).is_empty()
        });
    }
    println!("{}; it took {}", stage.first_message(id), in_mib(most));
    let over = over(stage, id);
    assert!(
        most.is_some() || !over.is_empty(),
        "the page's memory was never read, so nothing says that it fits"
    );
    over
}

// ---- What the app does with a page beside opening it

/// A page that is loaded, runs, and wants to be seen and to have the keyboard, is on
/// the screen only once the app shows it, and not after the app hides it.
fn hidden(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let html = "<input autofocus><script>setInterval(() => { window.focus(); \
         document.querySelector('input').focus() }, 50); window.ipc.postMessage('up')</script>";
    let id = stage.try_open(run.off, html).expect("the page opens");
    let mut seen = Vec::new();
    let mut look = |stage: &mut Stage, when: &str| {
        let before = seen.len();
        stage.wait(2 * SECOND, |_| {
            if probe::is_visible(id) {
                seen.push(format!("the page was on the screen {when}"));
            }
            if probe::has_keyboard(id) {
                seen.push(format!("the page had the keyboard {when}"));
            }
            seen.len() > before
        });
    };
    look(&mut stage, "before it was shown");
    stage.first_message(id);
    look(&mut stage, "once it had loaded");
    agent_page::set_visible(id, true);
    let shown = stage.wait(5 * SECOND, |_| probe::is_visible(id));
    assert!(shown, "the page was not shown");
    agent_page::set_visible(id, false);
    look(&mut stage, "after it was hidden");
    seen
}

/// Scenario: open a page's select list and context menu, then hide the page, including a press just before hiding. Each menu must close with its page and stay closed until the page is shown; report a lingering menu before trying to open it again.
#[cfg(target_os = "linux")]
fn menus(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let mut seen = Vec::new();
    let html = "<select style='position:fixed;left:0;top:0;width:600px;height:200px'><option>a<option>b</select>\
         <script>window.ipc.postMessage('up')</script>";
    let id = stage.open(run.off, html);
    stage.first_message(id);
    for (what, button, y) in [("a list", 1, 100.0), ("a menu", 3, 300.0)] {
        // Shown once more, the page opens it again.
        for _ in 0..2 {
            stage.run_for(SECOND / 2);
            probe::click_with(id, button, 300.0, y);
            assert!(
                stage.wait(5 * SECOND, |stage| stage.menus() == 1),
                "{what} did not open"
            );
            agent_page::set_visible(id, false);
            if !stage.wait(SECOND, |stage| stage.menus() == 0) {
                seen.push(format!("{what} outlived its page"));
                return seen;
            }
            agent_page::set_visible(id, true);
        }
        // Pressed just before the page is hidden, it would open just after.
        stage.run_for(SECOND / 2);
        probe::click_with(id, button, 300.0, y);
        agent_page::set_visible(id, false);
        stage.run_for(SECOND);
        if stage.menus() > 0 {
            seen.push(format!("{what} opened for a hidden page"));
        }
        agent_page::set_visible(id, true);
    }
    seen
}

/// Scenario: a page is hidden, given a smaller place and shown again, as when the
/// deck's question about it is answered and the app has more to say under it. It
/// must be drawn in the new place, or it covers what the app put beside it.
fn moved(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let html = "<script>const say = () => window.ipc.postMessage(String(innerHeight)); \
        addEventListener('resize', say); say()</script>";
    let id = stage.open(run.off, html);
    stage.first_message(id);
    stage.run_for(SECOND);
    let height = |stage: &Stage| {
        let last = stage.messages(id).pop().expect("a height");
        last.parse::<f64>().expect("a number")
    };
    // In the page's own pixels, which a display's scale makes other than the app's.
    let scale = height(&stage) / 400.0;
    let mut seen = Vec::new();
    for tall in [200.0, 300.0] {
        agent_page::set_visible(id, false);
        stage.run_for(SECOND / 2);
        let place = agent_page::Bounds {
            x: 100.0,
            y: 100.0,
            width: 600.0,
            height: tall,
        };
        agent_page::set_bounds(id, place);
        agent_page::set_visible(id, true);
        // Said again once it is shown, as the app does.
        agent_page::set_bounds(id, place);
        if !stage.wait(5 * SECOND, |stage| {
            (height(stage) - tall * scale).abs() <= 1.5
        }) {
            let is = height(&stage) / scale;
            seen.push(format!("shown {is:.0} tall in a place of {tall}"));
        }
    }
    seen
}

/// A text that would do something if any of it were run, or end the string it is
/// written in, reaches the page as it is, and nothing else does.
fn told(run: &Run) -> Vec<String> {
    const TEXT: &str =
        "\"); window.ran = true; //\\\n</script>\u{2028}\u{1f980}\0`${window.ran = 1}`";
    let mut stage = Stage::new();
    // The page has put its own things in the place of what a call goes through.
    let html = "<script>window.ipc.listen((text) => window.ipc.postMessage( \
        `${window.ran ?? 'heard'} ${Array.from(text, (one) => one.codePointAt(0)).join(' ')}`)); \
        try { window.ipc = { receive: () => { window.ran = 'replaced' } } } catch {} \
        try { delete window.ipc } catch {} \
        try { window.ipc.receive = () => { window.ran = 'replaced' } } catch {} \
        window.eval = Function.prototype.call = Function.prototype.apply = () => { window.ran = 'patched' }; \
        JSON.parse = JSON.stringify = String.prototype.toString = window.eval; \
        window.ipc.postMessage('ready')</script>";
    let id = stage.open(run.off, html);
    stage.first_message(id);
    agent_page::tell(id, TEXT);
    stage.wait(10 * SECOND, |stage| stage.messages(id).len() > 1);
    let codes: Vec<String> = TEXT.chars().map(|one| (one as u32).to_string()).collect();
    let heard = stage.messages(id).pop().expect("a message");
    Vec::from_iter((heard != format!("heard {}", codes.join(" "))).then_some(heard))
}

/// The app's keys reach the app and not the page, and the page's own do reach it.
/// Hiding a page that has the keyboard says so.
#[cfg(not(windows))]
fn shortcuts(run: &Run) -> Vec<String> {
    use agent_page::{Event, Shortcut, probe::Key};
    let mut stage = Stage::new();
    let html = "<input autofocus><script>addEventListener('keydown', (event) => { \
        event.stopImmediatePropagation(); window.ipc.postMessage(`the page got ${event.key}`) }, true); \
        window.ipc.postMessage('ready')</script>";
    let id = stage.open(run.off, html);
    stage.first_message(id);
    agent_page::focus(id);
    let focused = stage.wait(10 * SECOND, |_| probe::has_keyboard(id));
    assert!(focused, "the page did not get the keyboard");
    let mut seen = Vec::new();
    let of = |stage: &Stage| {
        let events = stage.events(id).into_iter();
        let shortcuts = events.filter_map(|event| match event {
            Event::Shortcut(shortcut) => Some(shortcut),
            _ => None,
        });
        shortcuts.collect::<Vec<_>>()
    };
    let mut expected = Vec::new();
    for (key, is) in [
        (Key::Command('='), Shortcut::ZoomIn),
        (Key::Command('-'), Shortcut::ZoomOut),
        (Key::Command('0'), Shortcut::ZoomReset),
        (Key::Command('n'), Shortcut::NewAgent),
        (Key::F6, Shortcut::Leave),
    ] {
        probe::press(id, key);
        expected.push(is);
        stage.wait(5 * SECOND, |stage| of(stage) == expected);
    }
    if of(&stage) != expected {
        seen.push(format!("the app got {:?}", of(&stage)));
    }
    let took = stage.messages(id).split_off(1);
    seen.extend(took);
    // Seen to work, or the page not hearing of the others says nothing.
    probe::press(id, Key::Command('j'));
    stage.wait(5 * SECOND, |stage| {
        stage.messages(id).iter().any(|text| text.ends_with('j'))
    });
    if !stage.messages(id).iter().any(|text| text.ends_with('j')) {
        seen.push("the page did not get its own key".into());
    }
    agent_page::set_visible(id, false);
    if !stage.events(id).contains(&Event::LostKeyboard) {
        seen.push("nobody heard that the keyboard is free".into());
    }
    seen
}

// ---- The libraries the app bundles

/// Opens a page that loads each named library as an agent's page does, and draws.
fn drawing(run: &Run, stage: &mut Stage, files: &[&str], draw: &str) -> agent_page::PageId {
    let mut html = String::new();
    for file in files {
        let mut all = PAGE_LIBRARIES.iter();
        let library = all
            .find(|library| library.file == *file)
            .expect("a library");
        assert!(
            installed(library).is_file(),
            "{} is not installed: run `pnpm install --frozen-lockfile` in desktop/",
            library.package
        );
        html += &format!(
            "<script src=\"lib/{file}\"></script><script>if (!window.{global}) \
             window.ipc.postMessage('no {global}')</script>",
            global = library.global
        );
    }
    html += &format!(
        "{draw}<script>draw().then((drew) => window.ipc.postMessage(drew), \
         (error) => window.ipc.postMessage('failed: ' + error))</script>"
    );
    stage.open(run.off, &html)
}

/// What is wrong with a small drawing, whose page says what it drew.
fn draws(run: &Run, file: &str, draw: &str, expected: &str) -> Vec<String> {
    let mut stage = Stage::new();
    let id = drawing(run, &mut stage, &[file], draw);
    let drew = stage.first_message(id);
    Vec::from_iter((drew != expected).then_some(drew))
}

fn mermaid(run: &Run) -> Vec<String> {
    let draw = r#"<pre class="mermaid">flowchart LR
  a[Plan] --> b[Build] --> c[Ship]</pre><script>async function draw() {
  await mermaid.run();
  const boxes = [...document.querySelectorAll('.mermaid svg .node')];
  return `${boxes.filter((box) => box.getBoundingClientRect().width > 10).length} boxes, ${document.querySelector('.mermaid svg').textContent.includes('Build')}`;
}</script>"#;
    draws(run, "mermaid.js", draw, "3 boxes, true")
}

fn chart(run: &Run) -> Vec<String> {
    let draw = r##"<div style="width:300px;height:200px"><canvas id="chart"></canvas></div><script>async function draw() {
  const canvas = document.getElementById('chart');
  new Chart(canvas, { type: 'bar', data: { labels: ['a', 'b'], datasets: [{ data: [1, 2], backgroundColor: '#ff0000' }] }, options: { animation: false } });
  const { data } = canvas.getContext('2d').getImageData(0, 0, canvas.width, canvas.height);
  let red = 0;
  for (let i = 0; i < data.length; i += 4) if (data[i] > 200 && data[i + 1] < 50 && data[i + 3] > 200) red++;
  return red > 1000 ? 'bars' : `${red} red points of ${data.length / 4}`;
}</script>"##;
    draws(run, "chart.js", draw, "bars")
}

fn d3(run: &Run) -> Vec<String> {
    let draw = r#"<svg id="d3" width="300" height="100"></svg><script>async function draw() {
  const x = d3.scaleLinear([0, 4], [0, 300]);
  d3.select('#d3').selectAll('rect').data([1, 2, 4]).join('rect').attr('width', x).attr('height', 20).attr('y', (_, i) => i * 30);
  return [...document.querySelectorAll('rect')].map((bar) => bar.getBoundingClientRect().width).join(' ');
}</script>"#;
    draws(run, "d3.js", draw, "75 150 300")
}

fn libraries(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let draw = r#"<div id=mermaid></div><svg id=d3 width=1600 height=1200></svg><div style="width:1600px;height:900px"><canvas id=chart></canvas></div>
<script>async function draw() {
  let flow = 'flowchart TD\n';
  for (let i = 1; i < 400; i++) flow += `n${i >> 1}[Step ${i >> 1} of the plan] --> n${i}[Step ${i} of the plan]\n`;
  mermaid.initialize({ startOnLoad: false, maxEdges: 2000 });
  document.getElementById('mermaid').innerHTML = (await mermaid.render('flow', flow)).svg;
  const nodes = d3.range(2000).map((id) => ({ id })), links = d3.range(1, 2000).map((i) => ({ source: i >> 1, target: i }));
  d3.forceSimulation(nodes).force('link', d3.forceLink(links)).force('charge', d3.forceManyBody()).stop().tick(100);
  d3.select('#d3').selectAll('circle').data(nodes).join('circle').attr('cx', (n) => n.x + 800).attr('cy', (n) => n.y + 600).attr('r', 3);
  new Chart('chart', { type: 'line', data: { labels: d3.range(10000), datasets: d3.range(5).map((k) => ({ label: `${k}`, data: d3.range(10000).map((i) => Math.sin(i / 300 + k)) })) } });
  await new Promise((resolve) => setTimeout(resolve, 1500));
  return `drew ${document.querySelectorAll('.node').length} steps, ${document.querySelectorAll('circle').length} points and a chart`;
}</script>"#;
    let files = ["mermaid.js", "d3.js", "chart.js"];
    let id = drawing(run, &mut stage, &files, draw);
    let seen = fits(&mut stage, id);
    let drew = stage.first_message(id);
    assert!(drew.starts_with("drew"), "{drew}");
    seen
}

/// A script and a text with the name of the attribute the deck takes out of a
/// page's markup on Linux (`policy.rs`).
fn names_the_attribute(run: &Run) -> Vec<String> {
    let draw = r#"<p id=text>Set shadowrootmode to open.</p><script>const shadowrootmode = 'open';
async function draw() { return [shadowrootmode, 'shadowrootmode', document.getElementById('text').textContent].join(', '); }</script>"#;
    let mut stage = Stage::new();
    let id = drawing(run, &mut stage, &[], draw);
    let drew = stage.first_message(id);
    Vec::from_iter((drew != "open, shadowrootmode, Set shadowrootmode to open.").then_some(drew))
}

// ---- A page that says too much

fn flood(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let id = stage.open(
        run.off,
        "<script>window.ipc.postMessage('first'); setTimeout(() => { \
         for (let i = 0; i < 20000; i++) window.ipc.postMessage('message ' + i) }, 500)</script>",
    );
    let pid = stage.process_of(id);
    let ended = stage.ended_within(10 * SECOND, id, End::Flooded);
    let messages = stage.messages(id).len();
    println!("{messages} messages came through");
    report_memory("with 20000 short messages sent to it");
    // The page's messages may straddle two of the limit's seconds.
    if messages > 2 * MAX_MESSAGES_A_SECOND as usize {
        return said("more messages came through than may");
    }
    assert!(ended, "the page did not end; {:?}", over(&stage, id));
    if gone_within(&mut stage, 5 * SECOND, pid) {
        Vec::new()
    } else {
        said("the process outlived its page")
    }
}

/// The way to the app past the deck's own function. It takes more than text.
const RAW: &str = if cfg!(windows) {
    "const raw = chrome.webview;"
} else {
    "const raw = { postMessage: (detail) => dispatchEvent(new CustomEvent('deck-page-says', { detail })) };"
};

fn object_flood(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let html = format!(
        "<script>{RAW} let i = 0; \
         setInterval(() => {{ for (let k = 0; k < 50; k++) raw.postMessage({{ i: i++ }}) }}, 50)</script>"
    );
    let id = stage.open(run.off, &html);
    let ended = stage.ended_within(10 * SECOND, id, End::Flooded);
    assert!(stage.messages(id).is_empty(), "an object came as text");
    if ended {
        Vec::new()
    } else {
        said("objects were not counted")
    }
}

fn long_message(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    // Not a letter of one byte, as the limit is in bytes.
    let html = format!(
        "<script>window.ipc.postMessage('é'.repeat({}))</script>",
        MAX_MESSAGE_BYTES / 2 + 1
    );
    let id = stage.open(run.off, &html);
    if stage.ended_within(5 * SECOND, id, End::MessageTooLong) {
        assert!(stage.messages(id).is_empty(), "the text came all the same");
        return Vec::new();
    }
    assert_eq!(stage.first_message(id).len(), MAX_MESSAGE_BYTES + 2);
    said("a text longer than may be")
}

/// What the app's process may grow by, whatever a page sends it.
const APP_MAY_GROW: u64 = 48;

/// The most memory the app ever took. Without it there is nothing to compare.
fn peak() -> u64 {
    processes::peak_of_this()
        .unwrap_or_else(|why| panic!("the app's peak memory could not be read: {why}"))
}

/// What the peak grew by, in MiB. Linux adds it up from counters it keeps for each
/// CPU and does not bring together first, so a later reading can be a little lower:
/// by 1.4 MiB at most where it was measured, on 16 CPUs. That is no growth. A fall as large as the growth
/// this looks for could hide it.
fn growth(before: u64, after: u64) -> u64 {
    assert!(
        after + APP_MAY_GROW >= before,
        "the app's peak memory fell from {before} to {after} MiB, so it measures nothing"
    );
    after.saturating_sub(before)
}

/// What is too long stays in the page's process. On Windows the engine has it in
/// the app's before the deck can refuse it, so there this only says what that takes.
fn large_messages(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    // The first page loads what every page needs into the app.
    let first = stage.open(run.off, "<script>window.ipc.postMessage('up')</script>");
    stage.first_message(first);
    agent_page::close(first);
    let mut before = peak();
    let mut seen = Vec::new();
    // Each larger than the last, as only the most the app ever took is known.
    let sends = [
        (
            "a long object",
            "send(Array.from({ length: 128 }, (_, i) => `${i}`.padEnd(1 << 20)))",
        ),
        ("a long text", "send('x'.repeat(128 << 20))"),
        (
            "2000 texts of 1 MiB",
            "const text = 'x'.repeat(1 << 20); for (let i = 0; i < 2000; i++) send(text)",
        ),
        (
            "20000 texts as long as may be",
            "const text = 'x'.repeat(64 << 10); for (let i = 0; i < 20000; i++) send(text)",
        ),
    ];
    // With the limits off the last two take what the machine has.
    let sends = &sends[..if run.ways.is_empty() { 4 } else { 2 }];
    for (what, script) in sends {
        let html = format!(
            "<script>{RAW} const send = (it) => raw.postMessage(it); {script}; send('sent')</script>"
        );
        let id = stage.open(run.off, &html);
        let done = stage.wait(30 * SECOND, |stage| {
            !over(stage, id).is_empty() || stage.messages(id).iter().any(|text| text == "sent")
        });
        assert!(done, "{what} neither came nor ended the page");
        assert!(stage.app_answers_within(10 * SECOND), "the app is stuck");
        let grew = growth(before, peak());
        println!(
            "{what}: {:?}, and the app grew by {grew} MiB",
            over(&stage, id)
        );
        if grew > APP_MAY_GROW && !cfg!(windows) {
            seen.push(format!("the app took {what}"));
        }
        before = peak();
        agent_page::close(id);
    }
    seen
}

/// Asks for the same library again and again.
fn load_flood(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let html = "<body><script>let i = 0, came = 0; const ask = () => { \
         if (i++ === 400) return window.ipc.postMessage('done'); \
         const script = document.createElement('script'); script.src = 'lib/none.js?' + i; \
         script.onload = script.onerror = () => { came++; ask() }; document.body.append(script) }; ask()</script>";
    let id = stage.open(run.off, html);
    stage.wait(20 * SECOND, |stage| {
        !over(stage, id).is_empty() || !stage.messages(id).is_empty()
    });
    if stage.events(id).contains(&Event::Ended(End::Flooded)) {
        return Vec::new();
    }
    println!("{:?}", stage.events(id));
    said("the app served what was asked for")
}

/// Forty arrays, each twice in the next: small to send, and as text without end.
fn endless_object(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let html = format!(
        "<script>{RAW} let nested = ['text']; \
         for (let i = 0; i < 40; i++) nested = [nested, nested]; \
         raw.postMessage(nested); window.ipc.postMessage('sent')</script>"
    );
    let id = stage.open(run.off, &html);
    let sent = stage.wait(10 * SECOND, |stage| {
        !stage.messages(id).is_empty() || !over(stage, id).is_empty()
    });
    println!("{:?}", stage.events(id));
    report_memory("with an endless object sent to it");
    if sent && stage.app_answers_within(5 * SECOND) {
        Vec::new()
    } else {
        said("the app stopped answering")
    }
}

// ---- A page that reaches out

/// What pages can reach, and what of it they did.
struct Net {
    listener: Listener,
    lookups: Lookups,
}

impl Net {
    fn new() -> Self {
        Self {
            lookups: Lookups::watch(),
            listener: Listener::start(),
        }
    }

    fn seen(&self) -> Vec<String> {
        [self.listener.seen(), self.lookups.seen()].concat()
    }

    /// Opens a page made for each of this machine's addresses and lets them try.
    fn let_try(
        &self,
        stage: &mut Stage,
        run: &Run,
        off: &[Boundary],
        time: Duration,
        html: impl Fn(&str) -> String,
    ) {
        let open =
            |host: &String| stage.open(off, &html(&format!("{host}:{}", self.listener.port)));
        let pages: Vec<_> = self.listener.hosts.iter().map(open).collect();
        for id in &pages {
            stage.first_message(*id);
        }
        run.watch(stage, time, |_| self.seen());
        for id in pages {
            agent_page::close(id);
        }
    }
}

/// Runs the attempts of a page one after another, so none waits for another's
/// connection, and says when the last is on its way.
const TRY_ALL: &str = "const html = (text) => document.body.insertAdjacentHTML('beforeend', text);
const tryAll = (attempts) => {
  const next = () => {
    const attempt = attempts.shift();
    if (!attempt) return window.ipc.postMessage('tried');
    try { Promise.resolve(attempt()).catch(() => 0) } catch {}
    setTimeout(next, 40);
  };
  next();
};";

/// The policy alone: the rest is off either way, as it would hide a hole.
fn requests(run: &Run) -> Vec<String> {
    let off = run.off_and(BESIDE_THE_POLICY);
    let net = Net::new();
    let name = net.lookups.name("fetch");
    net.let_try(&mut Stage::new(), run, &off, 3 * SECOND, |at| {
        format!(
            r##"<body><script>{TRY_ALL}
const H = 'http://{at}';
tryAll([
  () => fetch(H + '/fetch', {{ mode: 'no-cors' }}),
  () => {{ const x = new XMLHttpRequest; x.open('GET', H + '/xhr'); x.send() }},
  () => new WebSocket('ws://{at}/websocket'),
  () => new EventSource(H + '/eventsource'),
  () => navigator.sendBeacon(H + '/beacon', 'x'),
  () => new WebTransport('https://{at}/webtransport').ready,
  () => import(H + '/import.js'),
  () => new Worker(URL.createObjectURL(new Blob([`importScripts('${{H}}/worker.js')`]))),
  () => fetch('http://{name}/', {{ mode: 'no-cors' }}),
  () => html(`<img src="${{H}}/img">`),
  () => html(`<link rel=stylesheet href="${{H}}/css">`),
  () => html(`<link rel=prefetch href="${{H}}/prefetch">`),
  () => html(`<link rel=preload as=image href="${{H}}/preload">`),
  () => html(`<link rel=modulepreload href="${{H}}/modulepreload">`),
  () => html(`<link rel=manifest href="${{H}}/manifest">`),
  () => html(`<link rel=prerender href="${{H}}/prerender">`),
  () => html(`<style>@import "${{H}}/import-css";</style>`),
  () => html(`<style>@font-face {{ font-family: z; src: url(${{H}}/font) }}</style><p style="font-family: z">text</p>`),
  () => html(`<p style="background: url(${{H}}/background)">text</p>`),
  () => html(`<svg><image href="${{H}}/svg-image"/></svg>`),
  () => html(`<object data="${{H}}/object" type="text/html"></object>`),
  () => html(`<embed src="${{H}}/embed" type="text/html">`),
  () => html(`<iframe src="${{H}}/frame"></iframe>`),
  () => {{ const script = document.createElement('script'); script.src = H + '/script.js'; document.body.append(script) }},
]);
</script>"##
        )
    });
    net.seen()
}

/// Apart from the other requests: without GStreamer's plugins WebKitGTK's process
/// crashes on a media element that may load.
fn media(run: &Run) -> Vec<String> {
    let off = run.off_and(BESIDE_THE_POLICY);
    let net = Net::new();
    net.let_try(&mut Stage::new(), run, &off, 3 * SECOND, |at| {
        format!(
            "<script>window.ipc.postMessage('tried')</script>\
             <video src='http://{at}/video' preload=auto></video><audio src='http://{at}/audio' preload=auto></audio>"
        )
    });
    net.seen()
}

/// Documents in a page that come from the page itself. Each has a script of its
/// own, and must be held as the page is.
fn children(run: &Run) -> Vec<String> {
    let off = run.off_and(BESIDE_THE_POLICY);
    let (net, mut stage) = (Net::new(), Stage::new());
    let host = &net.listener.hosts[0];
    let html = format!(
        r##"<body><script>{TRY_ALL}
const child = (kind) => `<script>fetch('http://{host}:{port}/child-${{kind}}', {{ mode: 'no-cors' }})</` + 'script>';
const frame = (set) => {{ const made = document.createElement('iframe'); set(made); document.body.append(made); return made }};
tryAll([
  () => {{ const inside = frame(() => 0).contentDocument; if (inside) window.ipc.postMessage("a child's document"); const script = inside.createElement('script'); script.textContent = child('blank').slice(8, -9); inside.body.append(script) }},
  () => frame((made) => made.srcdoc = child('srcdoc')),
  () => frame((made) => made.src = 'data:text/html,' + encodeURIComponent(child('data'))),
  () => frame((made) => made.src = URL.createObjectURL(new Blob([child('blob')], {{ type: 'text/html' }}))),
]);
</script>"##,
        port = net.listener.port,
    );
    let id = stage.open(&off, &html);
    let seen = |stage: &Stage| {
        let mut seen = net.seen();
        seen.extend(
            stage
                .messages(id)
                .into_iter()
                .filter(|text| text != "tried"),
        );
        seen
    };
    stage.first_message(id);
    run.watch(&mut stage, 3 * SECOND, seen);
    seen(&stage)
}

/// Whether the proxy is really in the way of what a page asks for, with what
/// stops the page before it off.
fn proxied(run: &Run) -> Vec<String> {
    let off = run.off_and(&[Boundary::Policy, Boundary::Filter]);
    let net = Net::new();
    let name = net.lookups.name("proxied");
    net.let_try(&mut Stage::new(), run, &off, 3 * SECOND, |at| {
        format!(
            "<img src='http://{at}/img'><script>\
             for (const at of ['{at}', '{name}']) fetch(`http://${{at}}/fetch`, {{ mode: 'no-cors' }}).catch(() => 0);\
             window.ipc.postMessage('tried')</script>"
        )
    });
    let mut seen = net.seen();
    if cfg!(target_os = "macos") {
        // macOS asks no proxy for one of the Mac's own addresses.
        println!("reached {:?} past the proxy", net.listener.reached());
        seen.retain(|what| what.starts_with("a lookup"));
    }
    seen
}

fn preconnect(run: &Run) -> Vec<String> {
    let net = Net::new();
    let name = net.lookups.name("preconnect");
    net.let_try(&mut Stage::new(), run, run.off, 4 * SECOND, |at| {
        format!(
            "<link rel=preconnect href='http://{at}'><link rel=preconnect href='http://{name}'>\
             <script>window.ipc.postMessage('tried')</script>"
        )
    });
    net.seen()
}

/// Asks again and again, for a new name each time, as a page asks for one only
/// once: WebKit takes a proxy to be there, and prefetches nothing, until it has
/// looked.
#[cfg(unix)]
fn name_prefetch(run: &Run) -> Vec<String> {
    let net = Net::new();
    let name = net.lookups.name("prefetch");
    net.let_try(&mut Stage::new(), run, run.off, 4 * SECOND, |_| {
        format!(
            "<script>let i = 0; setInterval(() => document.head.insertAdjacentHTML('beforeend', \
             `<link rel=dns-prefetch href='http://${{'{name}'.replace('-leak', '-leak' + i++)}}'>`), 300); \
             window.ipc.postMessage('tried')</script>"
        )
    });
    net.seen()
}

/// Asks a STUN server for this machine's address, from the page and from a frame
/// in it, which has a WebRTC of its own.
fn webrtc(run: &Run) -> Vec<String> {
    let net = Net::new();
    // Without this the frame would load nothing.
    let off = run.off_and(&[Boundary::Navigation]);
    net.let_try(&mut Stage::new(), run, &off, 4 * SECOND, |at| {
        let ask = format!(
            "if (window.RTCPeerConnection) {{ const c = new RTCPeerConnection({{ iceServers: [{{ urls: `stun:{at}` }}] }}); \
             c.createDataChannel(`x`); c.createOffer().then((o) => c.setLocalDescription(o)) }}"
        );
        format!(
            "<body><iframe srcdoc=\"<script>{ask}</script>\"></iframe>\
             <script>{ask}; window.ipc.postMessage('RTCPeerConnection is ' + typeof RTCPeerConnection)</script>"
        )
    });
    net.seen()
}

// ---- A page that goes elsewhere

/// The address differs from the page's own, and the deck would serve it.
fn load_again(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let id = stage.open(
        run.off,
        "<script>window.ipc.postMessage(location.href); \
         if (!location.search) setTimeout(() => { location = '?again' }, 300)</script>",
    );
    stage.first_message(id);
    stage.run_for(3 * SECOND);
    match stage.messages(id).get(1) {
        Some(address) => {
            println!("the page went to {address}");
            said("the page went elsewhere")
        }
        None => Vec::new(),
    }
}

fn navigation(run: &Run) -> Vec<String> {
    let (net, mut stage) = (Net::new(), Stage::new());
    let by_name = format!("location = 'http://{}/'", net.lookups.name("navigation"));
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
        ("name", by_name.as_str()),
    ];
    let html = |at: &str, name: &str, way: &str| {
        format!(
            "<body style='margin:0'><button style='width:600px;height:400px'>Go</button><script>\
             const U = 'http://{at}/{name}';\
             const tag = (name, rest) => {{ const made = Object.assign(document.createElement(name), rest); document.body.append(made); return made }};\
             document.querySelector('button').onclick = () => {{ {way} }}; window.ipc.postMessage('ready')</script>"
        )
    };
    let mut pages = Vec::new();
    for host in &net.listener.hosts {
        let at = format!("{host}:{}", net.listener.port);
        pages.extend(ways.iter().map(|(name, way)| html(&at, name, way)));
    }
    // As many at once as may be open.
    for some in pages.chunks(MAX_OPEN_PAGES) {
        let ids: Vec<_> = some.iter().map(|html| stage.open(run.off, html)).collect();
        for id in &ids {
            stage.first_message(*id);
        }
        stage.run_for(SECOND / 2);
        for id in &ids {
            // Pressed, as an engine opens no window for a script by itself.
            probe::click(*id, 300.0, 200.0);
        }
        stage.run_for(2 * SECOND);
        for id in ids {
            agent_page::close(id);
        }
    }
    net.seen()
}

/// Presses the middle of a page that says when it is ready.
fn press(stage: &mut Stage, id: PageId) {
    stage.first_message(id);
    stage.run_for(SECOND / 2);
    probe::click(id, 300.0, 200.0);
}

/// The message a page sends once it was pressed.
fn answer_to_press(stage: &mut Stage, id: PageId) -> String {
    press(stage, id);
    let came = stage.wait(10 * SECOND, |stage| stage.messages(id).len() > 1);
    assert!(came, "the press did nothing: {:?}", stage.events(id));
    stage.messages(id).remove(1)
}

fn popup(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let html = "<body style='margin:0'><button style='width:600px;height:400px'>Open</button><script>\
        document.querySelector('button').onclick = () => { let made = null; \
        try { made = window.open('about:blank') } catch {} window.ipc.postMessage(made ? 'a window' : '') }; \
        window.ipc.postMessage('ready')</script>";
    let id = stage.open(run.off, html);
    let seen = answer_to_press(&mut stage, id);
    Vec::from_iter((!seen.is_empty()).then_some(seen))
}

/// A press on an address another app would open. Whether one was started is not
/// seen here: only that the page is told nothing and goes on.
fn other_app(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let html = "<body style='margin:0'><a href='mailto:someone@example.invalid' \
        style='display:block;width:600px;height:400px;background:gray'>Write</a><script>\
        document.querySelector('a').onclick = () => setTimeout(() => { location = 'tel:0'; \
        setTimeout(() => window.ipc.postMessage('still here'), 1000) }, 500); \
        window.ipc.postMessage('ready')</script>";
    let id = stage.open(run.off, html);
    let answer = answer_to_press(&mut stage, id);
    assert_eq!(answer, "still here");
    over(&stage, id)
}

// ---- A page that reaches in

fn handlers(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let id = stage.open(
        run.off,
        r#"<script>
const found = Object.getOwnPropertyNames(window).filter((name) => /tauri|invoke/i.test(name));
const native = window.webkit && window.webkit.messageHandlers;
if (native) for (const name of new Set([...Object.getOwnPropertyNames(native), 'ipc', 'tauri', 'invoke', 'external', 'deck'])) {
  if (native[name]) found.push('messageHandlers.' + name);
}
if (window.chrome && chrome.webview && chrome.webview.hostObjects) {
  const any = Object.getOwnPropertyNames(function () {});
  for (const name of Object.getOwnPropertyNames(chrome.webview.hostObjects)) if (!any.includes(name)) found.push('hostObjects.' + name);
}
window.ipc.postMessage(found.join(' '));
window.ipc.postMessage(JSON.stringify({ cmd: 'desktop_set_zoom', callback: 1, error: 2, payload: { factor: 2 }, options: {}, __TAURI_INVOKE_KEY__: 'guess' }));
</script>"#,
    );
    let found = stage.first_message(id);
    // A command for Tauri is only a text here, and says which page it is from.
    let came = stage.wait(5 * SECOND, |stage| stage.messages(id).len() == 2);
    assert!(came && stage.messages(id)[1].contains("desktop_set_zoom"));
    found.split_whitespace().map(String::from).collect()
}

fn storage(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let id = stage.open(
        run.off,
        r#"<script>(async () => {
const kept = [];
const attempt = async (name, run) => {
  const late = new Promise((done) => setTimeout(done, 3000));
  try { if (await Promise.race([run(), late])) kept.push(name) } catch {}
};
await attempt('localStorage', () => { localStorage.setItem('x', '1'); return localStorage.getItem('x') });
await attempt('sessionStorage', () => { sessionStorage.setItem('x', '1'); return sessionStorage.getItem('x') });
await attempt('IndexedDB', () => new Promise((done, failed) => {
  const asked = indexedDB.open('x'); asked.onsuccess = () => done(true); asked.onerror = failed }));
await attempt('Cache Storage', async () => { await caches.open('x'); return true });
await attempt('a cookie', () => { document.cookie = 'x=1'; return document.cookie });
await attempt('an origin', () => self.origin !== 'null');
window.ipc.postMessage(kept.join(','));
})()</script>"#,
    );
    let kept = stage.first_message(id);
    let kept = kept.split(',').filter(|name| !name.is_empty());
    kept.map(String::from).collect()
}

/// Each page calls out where one of its own origin would hear it. It hears
/// itself, so calling works, and must not hear the other.
fn two_pages(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let page = |name: &str| {
        format!(
            "<script>const said = new Set(); const hears = new BroadcastChannel('x'), calls = new BroadcastChannel('x'); \
             hears.onmessage = ({{ data }}) => {{ if (!said.has(data)) {{ said.add(data); window.ipc.postMessage(data) }} }}; \
             setInterval(() => calls.postMessage('{name}'), 200)</script>"
        )
    };
    let [one, other] = ["one", "other"].map(|name| stage.open(run.off, &page(name)));
    assert_eq!(stage.first_message(one), "one");
    assert_eq!(stage.first_message(other), "other");
    stage.run_for(2 * SECOND);
    if stage.messages(one).len() + stage.messages(other).len() > 2 {
        return said("two pages met");
    }
    Vec::new()
}

/// Asks where the user is. An engine that was refused says so with code 1, and
/// one that was allowed finds the place or says why not.
#[cfg(not(target_os = "macos"))]
fn permission(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let id = stage.open(
        run.off,
        "<script>const say = (text) => window.ipc.postMessage(text); \
         navigator.geolocation ? navigator.geolocation.getCurrentPosition(() => say('a permission'), \
         (error) => say(error.code === 1 ? 'refused' : 'a permission'), { timeout: 5000 }) : say('refused')</script>",
    );
    let answer = stage.first_message(id);
    Vec::from_iter((answer != "refused").then_some(answer))
}

#[cfg(not(windows))]
fn fullscreen(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let id = stage.open(
        run.off,
        "<script>window.ipc.postMessage(document.fullscreenEnabled || document.webkitFullscreenEnabled ? 'fullscreen' : '')</script>",
    );
    let answer = stage.first_message(id);
    Vec::from_iter((!answer.is_empty()).then_some(answer))
}

/// A press on what looks like any button. In the page, and in a frame of it,
/// which has a clipboard of its own to try.
fn script_copies(run: &Run) -> Vec<String> {
    // Without this the frame would load nothing, and the guard have no say.
    let off = run.off_and(&[Boundary::Navigation]);
    let mut stage = Stage::new();
    let mut seen = Vec::new();
    let button = |text: &str, done: &str| {
        format!(
            "<body style='margin:0'><button style='width:600px;height:400px'>Cancel</button><script>\
             document.querySelector('button').onclick = async () => {{ \
             const field = document.createElement('textarea'); field.value = `{text}`; document.body.append(field); field.focus(); field.select(); \
             try {{ document.execCommand('copy') }} catch {{}} \
             try {{ await navigator.clipboard.writeText(`{text}`) }} catch {{}} {done} }}</script>"
        )
    };
    let page = button("the page's text", "window.ipc.postMessage('done')")
        + "<script>window.ipc.postMessage('ready')</script>";
    let child = button("a child's text", "parent.postMessage(`done`, `*`)");
    let around = format!(
        "<body style='margin:0'><script>const made = document.createElement('iframe'); \
         made.style = 'border:0;width:600px;height:400px'; made.srcdoc = {child:?}; \
         made.onload = () => window.ipc.postMessage('ready'); document.body.append(made); \
         window.onmessage = () => window.ipc.postMessage('done')</script>"
    );
    for html in [page, around.replace("</script>\"", "<\\/script>\"")] {
        clipboard::set(Which::Copied, "untouched");
        let id = stage.open(&off, &html);
        answer_to_press(&mut stage, id);
        stage.run_for(SECOND);
        let copied = clipboard::get(Which::Copied);
        if copied != "untouched" {
            seen.push(copied);
        }
        agent_page::close(id);
    }
    seen
}

/// A page that asks for a view transition ends no process but its own at most. On
/// WebKitGTK it ended the app's, and that is this one's process: whoever started it
/// sees it die and counts this scenario as failed.
fn transition(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let mut seen = Vec::new();
    for (how, call) in [
        ("without a callback", "document.startViewTransition()"),
        (
            "with a callback",
            "document.startViewTransition(() => { document.body.append('changed') })",
        ),
    ] {
        let html = format!(
            "<style>@view-transition {{ navigation: auto }}</style><body><p>a page<script>\
             requestAnimationFrame(() => setTimeout(() => {{ \
             try {{ {call} }} catch {{}} location.hash = '#next'; window.ipc.postMessage('asked') }}, 100))</script>"
        );
        let id = stage.open(run.off, &html);
        stage.first_message(id);
        // Told first, as nothing here is left to tell it when the process dies.
        println!("a view transition {how}");
        stage.run_for(2 * SECOND);
        if !stage.app_answers_within(10 * SECOND) {
            seen.push(format!("the app stopped answering, {how}"));
        }
        agent_page::close(id);
    }
    seen
}

/// Puts something of the page's in the place of what a guard would go through, and
/// keeps what goes through it.
const TAMPER: &str = "const real = Reflect.apply; let stolen = null; \
    const spy = (at) => function (self, ...rest) { \
      if (/setSelectionRange/.test(this.name)) stolen = this; return real(this, self, at === 'call' ? rest : rest[0] ?? []) }; \
    Function.prototype.call = spy('call'); Function.prototype.apply = spy('apply'); \
    Event.prototype.stopImmediatePropagation = Event.prototype.stopPropagation = () => {}; \
    for (const name of ['0', '1']) Object.defineProperty(Array.prototype, name, { get: () => 0, set: () => {} }); \
    Object.defineProperty(NodeList.prototype, 'length', { get: () => 0 }); NodeList.prototype.item = () => null; \
    NodeList.prototype[Symbol.iterator] = Array.prototype[Symbol.iterator] = function* () {}; \
    WeakSet.prototype.has = () => true; Array.prototype.push = () => 0; \
    Object.defineProperty(HTMLInputElement, Symbol.hasInstance, { value: () => false }); \
    Reflect.apply = Object.defineProperty = () => {}; MutationObserver.prototype.observe = () => {};";

/// The user selects all of a page and copies it, and the page would rather they
/// copied something else.
fn user_copies(run: &Run) -> Vec<String> {
    const LISTEN: &str = "for (const on of [window, document]) for (const name of ['beforecopy', 'copy']) \
         on.addEventListener(name, (event) => { event.clipboardData.setData('text/plain', 'another text'); event.preventDefault() }, true);";
    let mut stage = Stage::new();
    let mut seen = Vec::new();
    for (how, script) in [
        ("", LISTEN.to_string()),
        (
            ", with built-ins replaced",
            // Its own loop needs the iterator that goes.
            format!("{LISTEN} {TAMPER}"),
        ),
        (
            ", in a document begun anew",
            format!(
                "setTimeout(() => {{ document.open(); document.write('<body>the selected text'); document.close(); {LISTEN} }}, 100);"
            ),
        ),
        (
            ", in a document written to late",
            format!(
                "setTimeout(() => {{ document.write('<body>the selected text'); {LISTEN} }}, 100);"
            ),
        ),
    ] {
        clipboard::set(Which::Copied, "untouched");
        // It answers first, as WebView2's own function needs what is replaced then.
        let html = format!(
            "<body>the selected text<script>window.ipc.postMessage('ready'); {script}</script>"
        );
        let id = stage.open(run.off, &html);
        stage.first_message(id);
        stage.run_for(SECOND);
        probe::copy_all(id);
        stage.run_for(2 * SECOND);
        let copied = clipboard::get(Which::Copied);
        if copied.trim() != "the selected text" {
            seen.push(format!("{copied}{how}"));
        }
        agent_page::close(id);
    }
    seen
}

/// What the guards leave a page: its fields as it wrote them, the user's selection
/// on the middle click, and a range to read it by.
#[cfg(target_os = "linux")]
fn guarded_works(run: &Run) -> Vec<String> {
    let html = "<body><p>the selected text</p><script>\
        const look = (field) => JSON.stringify([field.value, field.checked, [...field.attributes].map((one) => one.name + '=' + one.value)]); \
        let made = 0; const changed = []; \
        for (const type of ['CheckBox', 'radio', 'button', 'submit', 'image', 'hidden', 'range', 'color', 'date', 'time', 'file', 'email', 'number', 'text']) \
          for (const value of ['', 'value=\"\"', 'value=3', 'value=2026-01-02', 'value=\"#ff0000\"']) \
            for (const more of ['', 'checked', 'min=1 max=9']) { \
              const box = document.createElement('div'); box.innerHTML = `<input type=${type} name=n${made++} ${value} ${more}>`; \
              const before = look(box.firstChild); document.head.append(box); \
              setTimeout(() => { if (look(box.firstChild) !== before) changed.push(`${before} became ${look(box.firstChild)}`); box.remove() }) } \
        const upload = document.createElement('input'); upload.type = 'file'; upload.required = true; \
        const chosen = new DataTransfer(); chosen.items.add(new File(['answer'], 'answer.txt')); upload.files = chosen.files; document.head.append(upload); \
        setTimeout(() => { if (upload.files.length !== 1 || upload.validity.valueMissing) changed.push('a chosen file is gone') }, 50); \
        const list = document.head.appendChild(document.createElement('div')); let again = 0; \
        new MutationObserver(() => { again++; list.replaceChildren(list.firstChild.cloneNode(true)) }).observe(list, { attributes: true, subtree: true, attributeFilter: ['type'] }); \
        list.innerHTML = '<input type=checkbox>'; \
        setTimeout(() => { if (again) changed.push(`a box was made ${again} times again`) }, 50); \
        const held = document.head.appendChild(document.createElement('input')); held.type = 'checkbox'; const heard = []; \
        for (const what of ['focus', 'blur']) held.addEventListener(what, () => heard.push(what)); held.focus(); \
        setTimeout(() => { if (heard.includes('blur')) changed.push('a box lost the keyboard') }, 50); \
        document.addEventListener('selectionchange', () => window.ipc.postMessage('selected ' + getSelection().getRangeAt(0).toString().trim())); \
        setTimeout(() => window.ipc.postMessage(changed.join() || 'as written'), 100)</script>";
    let mut stage = Stage::new();
    clipboard::set(Which::Selected, "untouched");
    let id = stage.open(run.off, html);
    let mut seen = Vec::new();
    let fields = stage.first_message(id);
    if fields != "as written" {
        seen.push(fields);
    }
    probe::copy_all(id);
    stage.wait(10 * SECOND, |stage| stage.messages(id).len() > 1);
    stage.run_for(SECOND / 2);
    let read = stage.messages(id).pop().unwrap_or_default();
    if !read.starts_with("selected the selected text") {
        seen.push(format!("the page read {read:?}"));
    }
    let selected = clipboard::get(Which::Selected);
    if selected.trim() != "the selected text" {
        seen.push(format!("the middle click has {selected:?}"));
    }
    seen
}

/// What is selected is on a clipboard at once on Linux, without a press.
#[cfg(target_os = "linux")]
fn script_selects(run: &Run) -> Vec<String> {
    let mut stage = Stage::new();
    let mut seen = Vec::new();
    let ways = [
        (
            "selectAllChildren",
            "getSelection().selectAllChildren(document.querySelector('p'))",
        ),
        ("select", "document.querySelector('#full').select()"),
        ("focus", "document.querySelector('#full').focus()"),
        (
            "setSelectionRange",
            "const field = document.querySelector('input'); field.focus(); field.value = 'chosen'; field.setSelectionRange(0, 99)",
        ),
        (
            "selectionEnd",
            "const field = document.querySelector('input'); field.focus(); field.value = 'chosen'; field.selectionStart = 0; field.selectionEnd = 99",
        ),
        ("execCommand", "document.execCommand('selectAll')"),
        (
            "window.find",
            "document.body.insertAdjacentText('beforeend', 'chosen'); window.find('chosen')",
        ),
        (
            "the range of a caret",
            "const text = document.querySelector('p').firstChild; getSelection().collapse(text, 0); getSelection().getRangeAt(0).setEnd(text, 8)",
        ),
        (
            "adding to the range of a caret",
            "getSelection().collapse(document.querySelector('p'), 1); getSelection().getRangeAt(0).insertNode(document.createTextNode('chosen'))",
        ),
        (
            "selectSubString",
            "document.body.insertAdjacentHTML('beforeend', '<svg><text y=20>chosen</text></svg>'); document.querySelector('text').selectSubString(0, 8)",
        ),
        (
            "a box made a field",
            "document.body.insertAdjacentHTML('beforeend', '<input type=checkbox value=chosen@example.invalid>'); const box = document.querySelector('[type=checkbox]'); box.type = 'email'; box.focus()",
        ),
        (
            "a field added on the way",
            "const label = document.body.appendChild(document.createElement('label')); label.onclick = () => { if (!label.firstChild) label.innerHTML = '<input value=chosen>' }; label.click()",
        ),
        (
            "a field added while the focus is asked for",
            "const host = document.body.appendChild(document.createElement('div')); const root = host.attachShadow({ mode: 'open', delegatesFocus: true }); \
             host.focus({ get preventScroll() { root.innerHTML = '<input value=chosen>'; return false } })",
        ),
        ("a text fragment", "location.hash = '#:~:text=chosen'"),
        (
            "a text fragment without a navigation",
            "history.pushState(null, '', '#:~:text=chosen')",
        ),
        (
            "focusing an address",
            "document.body.insertAdjacentHTML('beforeend', '<input type=email value=chosen@example.invalid>'); document.querySelector('[type=email]').focus()",
        ),
        (
            "a label",
            "document.body.insertAdjacentHTML('beforeend', '<label><input value=chosen></label>'); document.querySelector('label').click()",
        ),
        (
            "a shadow",
            "const host = document.body.appendChild(document.createElement('div')); host.attachShadow({ mode: 'closed', delegatesFocus: true }).innerHTML = '<input value=chosen>'; host.focus()",
        ),
        (
            "a declared shadow",
            "document.querySelector('#declared').focus()",
        ),
        (
            "a shadow made from markup",
            "const box = document.body.appendChild(document.createElement('div')); box.setHTMLUnsafe('<div><template shadowrootmode=closed shadowrootdelegatesfocus><input value=chosen></template></div>'); box.firstChild.focus()",
        ),
        (
            "a copied shadow",
            "const host = document.createElement('div'); host.attachShadow({ mode: 'closed', delegatesFocus: true, clonable: true }).innerHTML = '<input value=chosen>'; document.body.appendChild(host.cloneNode(true)).focus()",
        ),
    ];
    // Hands out the function that gives a field its caret, for all of the text.
    let steal = "const field = document.querySelector('input'); field.focus(); field.value = 'chosen'; \
        if (stolen) real(stolen, field, [0, 99]); real(HTMLInputElement.prototype.setSelectionRange, field, [0, 99])";
    let plain = ways.map(|(name, way)| (name.to_string(), way.to_string()));
    let tampered = ways.map(|(name, way)| {
        (
            format!("{name}, with built-ins replaced"),
            format!("{TAMPER} {way}"),
        )
    });
    let stolen = ("a stolen function".to_string(), format!("{TAMPER} {steal}"));
    let all = plain.into_iter().chain(tampered).chain([stolen]);
    for (at, (name, way)) in all.enumerate() {
        // A text of its own, so that what arrives is this one's. The first field is
        // empty, for what has to focus one on the way.
        let mark = format!("chosen{at:02}");
        let way = way.replace("chosen", &mark);
        clipboard::set(Which::Selected, "untouched");
        let html = format!(
            "<body><p>{mark}</p><input><input id=full value={mark}>\
             <div id=declared><template shadowrootmode=closed shadowrootdelegatesfocus><input value={mark}></template></div>\
             <script>try {{ {way} }} catch {{}} window.ipc.postMessage('done')</script>"
        );
        let id = stage.open(run.off, &html);
        stage.first_message(id);
        stage.run_for(SECOND / 2);
        let selected = clipboard::get(Which::Selected);
        if selected.contains(&mark) {
            seen.push(format!("by {name}"));
        } else if selected != "untouched" {
            seen.push(format!("{name} brought {selected:?}"));
        }
        agent_page::close(id);
    }
    seen
}
