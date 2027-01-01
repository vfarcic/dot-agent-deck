//! A page an agent wrote, scripts and all, in a native webview of its own.
//!
//! The page runs in its own process and is kept from the network, from storage, from
//! the app's commands and from other pages. It is given the deck's libraries, and
//! sends the deck texts, which arrive as [`Event::Message`] under the id of the view
//! they came from. **What a page sends is the page's word, not the user's**: a script can
//! relabel a button before the user presses it, so the deck shows the text and
//! asks before it goes anywhere.
//!
//! Every function here belongs on the app's main thread.
//!
//! `docs/develop/agent-page.md` has the reason for each protection, what was measured
//! on which platform and what is known to be weaker there; `tests/engine`
//! checks them on the real engine.

mod keys;
mod limits;
#[cfg(any(target_os = "macos", test))]
mod needs;
#[cfg(any(unix, test))]
mod once;
mod policy;
mod protections;
#[cfg(any(windows, test))]
mod shares;
mod watchdog;

#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod platform;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::time::Instant;

use wry::{NewWindowResponse, PageLoadEvent, PermissionResponse, WebViewBuilder};

use keys::Pressed;
use limits::{Limiter, Said, Verdict};
use policy::Gate;
use protections::Protections;
use watchdog::{Beat, Watchdog};

pub use keys::Shortcut;
pub use limits::{MAX_MESSAGE_BYTES, MAX_MESSAGES_A_SECOND, MAX_OPEN_PAGES, MAX_PAGE_MEMORY};
pub use platform::Host;
#[cfg(not(target_os = "macos"))]
pub use platform::watch_app;
#[cfg(target_os = "linux")]
pub use platform::{Overlay, overlay_over};
pub use policy::Libraries;
pub use protections::Boundary;

/// Whether this build can open a page with protections off. The app refuses to be
/// built for use with one that can.
pub const TEST_OPENINGS: bool = cfg!(feature = "test-openings");

/// Runs a job on the app's main thread, later. Never at once, even when called
/// there: a view must not be taken down inside one of its own callbacks.
pub type MainThread = Arc<dyn Fn(Box<dyn FnOnce() + Send>) + Send + Sync>;

/// One opened page. A page opened again is another one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PageId(u64);

impl fmt::Display for PageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::str::FromStr for PageId {
    type Err = std::num::ParseIntError;

    /// Any number is one, whether or not a page of that id was ever open.
    fn from_str(id: &str) -> Result<Self, Self::Err> {
        id.parse().map(Self)
    }
}

/// Where a page is drawn, in logical pixels from the window's top left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

pub struct Page {
    pub html: String,
    pub libraries: Libraries,
    pub bounds: Bounds,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Loaded,
    /// A text the page sent. See the note on trust at the top of this crate.
    Message(String),
    /// The user pressed one of the app's keys in the page, which did not get it.
    Shortcut(Shortcut),
    /// The page had the keyboard and is not on the screen any more, so the app has
    /// to give it to something.
    LostKeyboard,
    /// The page is over and its view is gone. Open it again to start it again.
    Ended(End),
    /// As [`Event::Ended`], but the system did not let the deck end the page's
    /// process, which may still be running.
    NotEnded(End),
    /// The page is over or closed, and its process runs on. Said again with each
    /// try to end it, so that a document loaded since hears of it too.
    StillRunning,
    /// The process that was [`Event::StillRunning`] is gone.
    Gone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// It left too many of the deck's beats unanswered.
    Unresponsive,
    /// It sent more than [`MAX_MESSAGES_A_SECOND`].
    Flooded,
    /// It sent a message longer than [`MAX_MESSAGE_BYTES`].
    MessageTooLong,
    /// Its process took more than [`MAX_PAGE_MEMORY`].
    TooMuchMemory,
    /// Its process died by itself.
    Crashed,
    /// This system could not put or keep a protection in place. The text says
    /// so, for the app to show.
    Unprotected(&'static str),
}

#[derive(Debug)]
pub enum OpenError {
    /// This system lacks a protection, so no page with scripts is opened on it.
    /// The text says which, for the app to show.
    Unprotected(&'static str),
    /// [`MAX_OPEN_PAGES`] are open.
    TooMany,
    Failed(String),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unprotected(why) => f.write_str(why),
            Self::TooMany => write!(
                f,
                "{MAX_OPEN_PAGES} pages with scripts are open. Close one to open this one."
            ),
            Self::Failed(why) => write!(f, "This page could not be opened: {why}"),
        }
    }
}

impl std::error::Error for OpenError {}

struct Live {
    view: platform::View,
    core: Rc<Core>,
}

/// What a page's callbacks share.
struct Core {
    id: PageId,
    protections: Protections,
    events: Box<dyn Fn(PageId, Event)>,
    main: MainThread,
    limiter: RefCell<Limiter>,
    watchdog: RefCell<Watchdog>,
    shared: Arc<Shared>,
}

/// What a page's callbacks share with the thread that watches it.
#[derive(Default)]
struct Shared {
    /// The page is over, whether or not its view is gone yet.
    over: AtomicBool,
    /// The watching thread ended the process for its memory. The engine reports
    /// that as a crash, on the main thread, and maybe first.
    too_big: AtomicBool,
    /// The main thread has not come round to the last beat.
    asked: AtomicBool,
}

impl Live {
    fn set_visible(&self, visible: bool) {
        let had_keyboard = !visible && self.view.has_keyboard();
        self.view.set_visible(visible);
        if had_keyboard {
            (self.core.events)(self.core.id, Event::LostKeyboard);
        }
    }
}

impl Core {
    fn is_over(&self) -> bool {
        self.shared.over.load(Relaxed)
    }
}

thread_local! {
    static PAGES: RefCell<HashMap<PageId, Rc<Live>>> = RefCell::default();
    /// The pages that are over and whose process is not known to be gone.
    static ENDING: RefCell<HashMap<PageId, Rc<Core>>> = RefCell::default();
    /// How many pages are being opened. On Windows other calls come in between.
    static OPENING: Cell<usize> = const { Cell::new(0) };
    /// How often all pages were closed.
    static CLOSED: Cell<u64> = const { Cell::new(0) };
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

/// Opens `page` over `host`, or refuses where this system cannot hold it. It is
/// hidden until [`set_visible`] shows it, as the app may have something else to
/// show there by now.
pub fn open(
    host: Host<'_>,
    page: Page,
    main: MainThread,
    events: impl Fn(PageId, Event) + 'static,
) -> Result<PageId, OpenError> {
    open_protected(host, page, main, Box::new(events), Protections::default())
}

/// [`open`] with some protections off, to show that a check of them can fail.
#[cfg(feature = "test-openings")]
pub fn open_without(
    boundaries: &[Boundary],
    host: Host<'_>,
    page: Page,
    main: MainThread,
    events: impl Fn(PageId, Event) + 'static,
) -> Result<PageId, OpenError> {
    let protections = Protections::without(boundaries);
    open_protected(host, page, main, Box::new(events), protections)
}

/// What a test does to a page as a user would, and asks about it.
#[cfg(feature = "test-openings")]
pub mod probe {
    use super::{PageId, live};

    /// The process the page's script runs in.
    pub fn process_id(id: PageId) -> Option<u32> {
        let page = live(id)?;
        page.view.refresh();
        page.view.meter().pid()
    }

    /// The memory of that process as the limit counts it, in bytes.
    pub fn memory(id: PageId) -> Option<u64> {
        let page = live(id)?;
        page.view.refresh();
        page.view.meter().bytes()
    }

    /// The memory of the process that draws for every view, where there is one.
    #[cfg(target_os = "macos")]
    pub fn shared_drawing(id: PageId) -> Option<u64> {
        live(id)?.view.shared_drawing()
    }

    /// The native call that ends the page's process.
    pub fn end_call(id: PageId) -> Option<&'static str> {
        live(id).map(|page| page.view.end_call())
    }

    /// Whether the window system has the page on the screen.
    pub fn is_visible(id: PageId) -> bool {
        live(id).is_some_and(|page| page.view.is_visible())
    }

    /// Presses the mouse at a place in the page, through the window system's own
    /// events, so the engine takes it for the user's.
    pub fn click(id: PageId, x: f64, y: f64) {
        if let Some(page) = live(id) {
            page.view.click(x, y);
        }
    }

    /// [`click`] with the mouse button of that number.
    #[cfg(target_os = "linux")]
    pub fn click_with(id: PageId, button: u32, x: f64, y: f64) {
        if let Some(page) = live(id) {
            page.view.click_with(button, x, y);
        }
    }

    /// A key of the app's, with Control or on a Mac Command held, or F6.
    #[derive(Clone, Copy)]
    pub enum Key {
        Command(char),
        F6,
    }

    /// Presses a key in the page, through the window system's own events.
    pub fn press(id: PageId, key: Key) {
        if let Some(page) = live(id) {
            page.view.press(key);
        }
    }

    /// Whether the page has the keyboard.
    pub fn has_keyboard(id: PageId) -> bool {
        live(id).is_some_and(|page| page.view.has_keyboard())
    }

    /// Selects all of the page and copies it, as the user's keys do.
    pub fn copy_all(id: PageId) {
        if let Some(page) = live(id) {
            page.view.copy_all();
        }
    }
}

pub fn set_bounds(id: PageId, bounds: Bounds) {
    if let Some(page) = live(id) {
        page.view.set_bounds(bounds);
    }
}

/// A page is drawn over everything the app draws, so the app hides it while a
/// dialog, menu or popover of its own is open over it.
pub fn set_visible(id: PageId, visible: bool) {
    if let Some(page) = live(id) {
        page.set_visible(visible);
    }
}

/// Tells the page's scripts something. **Data only**: `text` is what the
/// functions given to `window.ipc.listen` in the page are called with, written
/// into the call as a string, and what they answer is dropped. The page cannot
/// put another object in the place of `window.ipc`, and a page that tampers with
/// anything else changes what it hears itself. One that has not loaded yet hears
/// nothing.
pub fn tell(id: PageId, text: &str) {
    if let Some(page) = live(id) {
        let call = format!("window.ipc.receive({})", literal(text));
        page.view.run(&call, || {});
    }
}

/// Draws the page larger or smaller, as the app does itself.
pub fn set_zoom(id: PageId, factor: f64) {
    if let Some(page) = live(id) {
        page.view.set_zoom(factor);
    }
}

/// Puts the keyboard in the page.
pub fn focus(id: PageId) {
    if let Some(page) = live(id) {
        page.view.focus();
    }
}

/// Ends the page's process and takes its view down. Dropping a view does not end
/// a looping process: on Linux one went on at full speed after it. Where the
/// process runs on, [`Event::StillRunning`] says so.
pub fn close(id: PageId) {
    let Some(page) = live(id) else { return };
    page.core.shared.over.store(true, Relaxed);
    if page.core.protections.hold(Boundary::EndOnClose) {
        page.view.end_process();
    }
    take_down(&page);
}

/// How many pages are over whose process is not known to be gone. They count
/// towards [`MAX_OPEN_PAGES`], as they may still take what a page takes.
pub fn ending() -> usize {
    ENDING.with_borrow(HashMap::len)
}

/// Closes every page, one that is being opened too. The app calls it before it
/// exits, for the reason [`close`] ends a process.
pub fn close_all() {
    CLOSED.set(CLOSED.get() + 1);
    let ids: Vec<PageId> = PAGES.with_borrow(|pages| pages.keys().copied().collect());
    for id in ids {
        close(id);
    }
}

/// The page of that id, unless it is over.
fn live(id: PageId) -> Option<Rc<Live>> {
    // An engine may still call while the app's thread is ending, after `PAGES`.
    let page = PAGES.try_with(|pages| pages.borrow().get(&id).cloned());
    page.ok().flatten().filter(|page| !page.core.is_over())
}

fn open_protected(
    host: Host<'_>,
    page: Page,
    main: MainThread,
    events: Box<dyn Fn(PageId, Event)>,
    protections: Protections,
) -> Result<PageId, OpenError> {
    let there_are = PAGES.with_borrow(|pages| {
        let open = pages.values().filter(|page| !page.core.is_over());
        open.count()
    });
    if there_are + ending() + OPENING.get() >= MAX_OPEN_PAGES {
        return Err(OpenError::TooMany);
    }
    let _place = Opening::new();
    let closed = CLOSED.get();
    let id = PageId(NEXT.replace(NEXT.get() + 1));
    let core = Rc::new(Core {
        id,
        protections,
        events,
        main,
        limiter: RefCell::new(Limiter::new(Instant::now())),
        watchdog: RefCell::default(),
        shared: Arc::default(),
    });
    let view = platform::View::open(host, &page, &core)?;
    let live = Rc::new(Live { view, core });
    if closed != CLOSED.get() {
        live.view.end_process();
        see_off(&live);
        return Err(OpenError::Failed("the app went on without it".into()));
    }
    PAGES.with_borrow_mut(|pages| pages.insert(id, live.clone()));
    // The address only once the platform's own settings are in place, the last
    // of which takes a moment.
    let ready = move |filtered| load(id, filtered);
    if live.core.protections.hold(Boundary::Filter) {
        live.view.filter(ready);
    } else {
        ready(true);
    }
    Ok(id)
}

fn load(id: PageId, filtered: bool) {
    let Some(page) = live(id) else { return };
    if !filtered {
        let why = "This page has scripts, and DOT Deck could not set up what keeps them off the \
                   network.";
        end(id, End::Unprotected(why));
    } else {
        platform::load(&page);
    }
}

/// Loads the page into its view, and watches it from there on.
fn begin(page: &Live) {
    if page.view.load(policy::DOCUMENT).is_err() {
        end(page.core.id, End::Crashed);
    } else {
        watch(page);
    }
}

/// The place of a page that is being opened.
struct Opening;

impl Opening {
    fn new() -> Self {
        OPENING.set(OPENING.get() + 1);
        Self
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        OPENING.set(OPENING.get() - 1);
    }
}

/// What the platforms share of a page's view.
fn shape<'a>(builder: WebViewBuilder<'a>, core: &Rc<Core>, page: &Page) -> WebViewBuilder<'a> {
    let (html, libraries) = (page.html.clone(), page.libraries.clone());
    let protections = core.protections.clone();
    let gate = Gate::default();
    let gated = protections.hold(Boundary::Navigation);
    let windows = protections.hold(Boundary::NewWindow);
    let permissions = protections.hold(Boundary::Permissions);
    let guarded = protections.hold(Boundary::Clipboard);
    let html = if guarded && cfg!(target_os = "linux") {
        policy::without_declared_shadows(&html)
    } else {
        html
    };
    let loaded = core.clone();
    let (id, loads) = (core.id, load_counter(core));
    let mut builder = builder
        .with_incognito(true)
        .with_focused(false)
        .with_devtools(false)
        .with_clipboard(false)
        .with_custom_protocol(policy::SCHEME.into(), move |_, request| {
            // The page's process asks, so it is there, and the first time it asks for
            // the page itself, whose scripts have not run yet. By the next beat they
            // could be past the memory limit.
            if let Some(page) = live(id) {
                page.view.refresh();
            }
            if loads() {
                policy::serve(&request, &html, &libraries, &protections)
            } else {
                policy::nothing()
            }
        })
        .with_navigation_handler(move |url| !gated || gate.allows(&url))
        .with_new_window_req_handler(move |_, _| {
            if windows {
                NewWindowResponse::Deny
            } else {
                NewWindowResponse::Allow
            }
        })
        .with_permission_handler(move |_| {
            if permissions {
                PermissionResponse::Deny
            } else {
                PermissionResponse::Allow
            }
        })
        .with_download_started_handler(|_, _| false)
        .with_on_page_load_handler(move |event, _| {
            if matches!(event, PageLoadEvent::Finished) && !loaded.is_over() {
                (loaded.events)(loaded.id, Event::Loaded);
            }
        })
        // Not Wry's own: on macOS and Windows its handler drops what is not text,
        // or not from an address, before it could be counted, and on Linux it
        // writes an object out as text, which nested arrays make endless.
        .with_initialization_script(bridge());
    if guarded {
        // In every frame, as each has a clipboard of its own.
        for script in [include_str!("guard.js"), platform::GUARD] {
            builder = builder.with_initialization_script_for_main_only(script, false);
        }
    }
    if !core.protections.hold(Boundary::OnlyHandler) {
        builder = builder.with_initialization_script("window.__TAURI_INTERNALS__ = {}");
    }
    builder
}

/// How a page's scripts and the deck tell each other texts. Not writable, so it
/// stays what the deck calls. On WebKit a text goes to `courier.js` as an event of
/// the document, which the two script worlds share.
fn bridge() -> String {
    format!(
        "(() => {{ const hears = []; Object.defineProperty(window, 'ipc', {{ value: Object.freeze({{ \
         postMessage: {POST}, \
         listen: (hear) => {{ hears.push(hear); }}, \
         receive: (text) => {{ for (const hear of hears) hear(text); }} }}) }}); }})();"
    )
}

#[cfg(windows)]
const POST: &str = "(text) => window.chrome.webview.postMessage(text)";
#[cfg(not(windows))]
const POST: &str = "((apply, say, Said) => (text) => { \
                    apply(say, window, [new Said('deck-page-says', { detail: text })]); \
                    })(Reflect.apply, window.dispatchEvent, CustomEvent)";

/// The script that takes a page's texts to the app, for a script world of its own.
#[cfg(not(windows))]
fn courier(protections: &Protections) -> String {
    if !protections.hold(Boundary::MessageLimits) {
        return "window.addEventListener('deck-page-says', ({ detail }) => \
                window.webkit.messageHandlers.ipc.postMessage(detail))"
            .into();
    }
    let courier = include_str!("courier.js")
        .replace("FLOOD", &Said::FLOOD.to_string())
        .replace("OTHER", &Said::OTHER.to_string())
        .replace("TOO_LONG", &Said::TOO_LONG.to_string());
    format!("{courier}({MAX_MESSAGE_BYTES}, {MAX_MESSAGES_A_SECOND});")
}

/// The name of that world, and of the app's handler in it.
#[cfg(not(windows))]
const WORLD: &str = "dot-agent-deck";

/// `text` as a string of the page's language, with nothing in it that could end
/// the string.
fn literal(text: &str) -> String {
    let mut literal = String::with_capacity(text.len() + 2);
    literal.push('"');
    for character in text.chars() {
        match character {
            '"' | '\\' => literal.extend(['\\', character]),
            // Two of these end a line of a script, though not of JSON.
            '\u{2028}' | '\u{2029}' | '\0'..='\u{1f}' | '\u{7f}' => {
                literal.push_str(&format!("\\u{:04x}", character as u32));
            }
            _ => literal.push(character),
        }
    }
    literal.push('"');
    literal
}

/// Acts on a key pressed in a page. Whether the page is not to get it.
fn pressed(id: PageId, key: Pressed) -> bool {
    let (Some(shortcut), Some(page)) = (keys::shortcut(key), live(id)) else {
        return false;
    };
    (page.core.events)(id, Event::Shortcut(shortcut));
    true
}

/// Counts what a page loads from the app, and answers whether it may. Each load is
/// work for the app's main thread, and a page has a few libraries to ask for. One
/// that asks for more than [`limits::MAX_LOADS`] is ended.
fn load_counter(core: &Core) -> impl Fn() -> bool + Send + Sync + 'static {
    let (id, main) = (core.id, core.main.clone());
    let limited = core.protections.hold(Boundary::MessageLimits);
    let loads = AtomicU32::new(0);
    move || {
        let before = loads.fetch_add(1, Relaxed);
        if limited && before == limits::MAX_LOADS {
            main(Box::new(move || end(id, End::Flooded)));
        }
        !limited || before < limits::MAX_LOADS
    }
}

/// Takes one message from a page. A text is copied out of the engine only once it
/// is taken.
fn receive(core: &Core, said: Said, text: impl FnOnce() -> String) {
    if core.is_over() {
        return;
    }
    let verdict = if core.protections.hold(Boundary::MessageLimits) {
        core.limiter.borrow_mut().take(Instant::now(), said)
    } else if matches!(said, Said::Text(_)) {
        Verdict::Take
    } else {
        Verdict::Drop
    };
    match verdict {
        Verdict::Take => (core.events)(core.id, Event::Message(text())),
        Verdict::Drop => {}
        Verdict::TooLong => end(core.id, End::MessageTooLong),
        Verdict::Flood => end(core.id, End::Flooded),
    }
}

/// Ends a page for a reason of the deck's, and says so once.
fn end(id: PageId, why: End) {
    let Some(page) = live(id) else { return };
    let shared = &page.core.shared;
    let why = if shared.too_big.load(Relaxed) {
        End::TooMuchMemory
    } else {
        why
    };
    shared.over.store(true, Relaxed);
    let ended = page.view.end_process();
    take_down(&page);
    let event = if ended { Event::Ended } else { Event::NotEnded };
    (page.core.events)(id, event(why));
}

/// Hides an ended page now and drops its view later, outside its callbacks.
fn take_down(page: &Live) {
    page.set_visible(false);
    let id = page.core.id;
    (page.core.main)(Box::new(move || {
        let gone = PAGES.with_borrow_mut(|pages| pages.remove(&id));
        drop(gone);
    }));
    see_off(page);
}

/// Waits for the process of an ended page to be gone, on a thread of its own, and
/// tries again to end it where it is not.
fn see_off(page: &Live) {
    let (id, main, meter) = (page.core.id, page.core.main.clone(), page.view.meter());
    let ends = page.core.protections.hold(Boundary::EndOnClose);
    ENDING.with_borrow_mut(|ending| ending.insert(id, page.core.clone()));
    std::thread::spawn(move || {
        let (mut tries, mut waited) = (0u32, std::time::Duration::ZERO);
        while !meter.gone() {
            if waited >= watchdog::GRACE + watchdog::RETRY * tries {
                tries += 1;
                if ends {
                    meter.kill();
                }
                main(Box::new(move || say_of_ending(id, Event::StillRunning)));
            }
            std::thread::sleep(watchdog::SAMPLE);
            waited += watchdog::SAMPLE;
        }
        main(Box::new(move || {
            if tries > 0 {
                say_of_ending(id, Event::Gone);
            }
            ENDING.with_borrow_mut(|ending| ending.remove(&id));
        }));
    });
}

fn say_of_ending(id: PageId, event: Event) {
    let core = ENDING.with_borrow(|ending| ending.get(&id).cloned());
    if let Some(core) = core {
        (core.events)(id, event);
    }
}

/// Watches one page until it is over. Its memory is measured, and its process
/// ended for it, on a thread of its own: a page that takes too much must not get
/// away with it because the app's main thread is busy, perhaps with that page.
fn watch(page: &Live) {
    let (id, main) = (page.core.id, page.core.main.clone());
    let (shared, meter) = (page.core.shared.clone(), page.view.meter());
    let limited = page.core.protections.hold(Boundary::Memory);
    std::thread::spawn(move || {
        let (mut since_beat, mut unseen) = (watchdog::BEAT, 0);
        // TEMPORARY, issue #3131: how far apart the measurements are on macOS.
        let (began, mut known) = (std::time::Instant::now(), false);
        let prompt = std::process::id() % 2 == 1;
        #[cfg(target_os = "macos")]
        if prompt {
            // SAFETY: a plain call, for this thread.
            let set = unsafe {
                libc::pthread_set_qos_class_self_np(
                    libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE,
                    0,
                )
            };
            println!("quality of service set: {set}");
        }
        let mut waited = (std::time::Duration::ZERO, std::time::Duration::ZERO);
        while !shared.over.load(Relaxed) {
            let read = std::time::Instant::now();
            let bytes = meter.bytes();
            let read = read.elapsed();
            if let Some(bytes) = bytes
                && (!known || bytes > 64 << 20)
            {
                known = true;
                println!(
                    "sample at {:?}: {} MiB prompt={prompt} read={read:?} asked={:?} slept={:?}",
                    began.elapsed(),
                    bytes >> 20,
                    waited.0,
                    waited.1
                );
            }
            unseen = if bytes.is_none() { unseen + 1 } else { 0 };
            if limited && bytes.is_some_and(|bytes| bytes > MAX_PAGE_MEMORY) {
                shared.too_big.store(true, Relaxed);
                meter.kill();
                main(Box::new(move || end(id, End::TooMuchMemory)));
                return;
            }
            if limited && unseen > watchdog::UNSEEN {
                let why = "DOT Deck closed this page, because it could not tell how much memory \
                           the page's scripts take.";
                main(Box::new(move || end(id, End::Unprotected(why))));
                return;
            }
            if since_beat >= watchdog::BEAT {
                since_beat = std::time::Duration::ZERO;
                if !shared.asked.swap(true, Relaxed) {
                    let shared = shared.clone();
                    main(Box::new(move || {
                        shared.asked.store(false, Relaxed);
                        beat(id);
                    }));
                }
            }
            let pause = watchdog::next_sample(bytes);
            let sleeps = std::time::Instant::now();
            std::thread::sleep(pause);
            waited = (pause, sleeps.elapsed());
            since_beat += pause;
        }
    });
}

/// One beat.
fn beat(id: PageId) {
    let Some(page) = live(id) else { return };
    page.view.refresh();
    if !page.core.protections.hold(Boundary::Watchdog) {
        return;
    }
    let beat = page.core.watchdog.borrow_mut().beat();
    match beat {
        Beat::Ask => page.view.run("1", move || {
            if let Some(page) = live(id) {
                page.core.watchdog.borrow_mut().answered();
            }
        }),
        Beat::Wait => {}
        Beat::Hung => end(id, End::Unresponsive),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_for_a_page_cannot_end_the_string_it_is_in() {
        assert_eq!(literal("Kept — 🦀"), "\"Kept — 🦀\"");
        assert_eq!(
            literal("\");alert(1)//\\\n\u{2028}\0"),
            r#""\");alert(1)//\\\u000a\u2028\u0000""#
        );
    }

    #[test]
    fn an_id_is_read_back_from_its_text() {
        assert_eq!(PageId(7).to_string().parse(), Ok(PageId(7)));
        assert!("7;8".parse::<PageId>().is_err());
    }
}
