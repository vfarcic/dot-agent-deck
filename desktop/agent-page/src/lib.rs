//! A page an agent wrote, scripts and all, in a native webview of its own.
//!
//! The page runs in its own process and reaches nothing: no network, no storage,
//! no command of the app, no other page. All it can do is send the deck short
//! texts, which arrive as [`Event::Message`] under the id of the view they came
//! from. **What a page sends is the page's word, not the user's**: a script can
//! relabel a button before the user presses it, so the deck shows the text and
//! asks before it goes anywhere.
//!
//! Every function here belongs on the app's main thread.
//!
//! `docs/develop/agent-page.md` has the reason for each protection and what was
//! measured on which platform; `tests/engine` checks them on the real engine.

mod limits;
mod policy;
mod protections;
mod watchdog;

#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod platform;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::Instant;

use wry::{NewWindowResponse, PageLoadEvent, PermissionResponse, WebViewBuilder};

use limits::{Limiter, Verdict};
use policy::Gate;
use protections::Protections;
use watchdog::{Beat, Watchdog};

pub use limits::{MAX_MESSAGE_BYTES, MAX_MESSAGES_A_SECOND};
pub use platform::Host;
#[cfg(target_os = "linux")]
pub use platform::overlay_over;
pub use policy::Libraries;
pub use protections::Boundary;

/// Runs a job on the app's main thread, later. Never at once, even when called
/// there: a view must not be taken down inside one of its own callbacks.
pub type MainThread = Arc<dyn Fn(Box<dyn FnOnce() + Send>) + Send + Sync>;

/// One opened page. A page opened again is another one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PageId(u64);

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
    /// A message longer than [`MAX_MESSAGE_BYTES`], dropped.
    MessageTooLong {
        bytes: usize,
    },
    /// The page is over and its view is gone. Open it again to start it again.
    Ended(End),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// Its script never yielded.
    Unresponsive,
    /// It sent more than [`MAX_MESSAGES_A_SECOND`].
    Flooded,
    /// Its process died by itself.
    Crashed,
}

#[derive(Debug)]
pub enum OpenError {
    /// This system lacks a protection, so no page with scripts is opened on it.
    /// The text says which, for the app to show.
    Unprotected(&'static str),
    Failed(String),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unprotected(why) => f.write_str(why),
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
    ended: Cell<bool>,
}

thread_local! {
    static PAGES: RefCell<HashMap<PageId, Rc<Live>>> = RefCell::default();
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

/// Opens `page` over `host`, or refuses where this system cannot hold it.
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

/// The process a page's script runs in, where the engine says.
#[cfg(all(feature = "test-openings", not(target_os = "linux")))]
pub fn process_id(id: PageId) -> Option<u32> {
    live(id).and_then(|page| page.view.process_id())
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
        page.view.set_visible(visible);
    }
}

/// Ends the page's process and takes its view down. Dropping a view does not end
/// a looping process: on Linux one went on at full speed after it.
pub fn close(id: PageId) {
    let Some(page) = live(id) else { return };
    page.core.ended.set(true);
    if page.core.protections.hold(Boundary::EndOnClose) {
        page.view.end_process();
    }
    take_down(&page);
}

/// Closes every page. The app calls it before it exits, for the reason
/// [`close`] ends a process.
pub fn close_all() {
    let ids: Vec<PageId> = PAGES.with_borrow(|pages| pages.keys().copied().collect());
    ids.into_iter().for_each(close);
}

/// The page of that id, unless it is over.
fn live(id: PageId) -> Option<Rc<Live>> {
    PAGES
        .with_borrow(|pages| pages.get(&id).cloned())
        .filter(|page| !page.core.ended.get())
}

fn open_protected(
    host: Host<'_>,
    page: Page,
    main: MainThread,
    events: Box<dyn Fn(PageId, Event)>,
    protections: Protections,
) -> Result<PageId, OpenError> {
    let id = PageId(NEXT.replace(NEXT.get() + 1));
    let core = Rc::new(Core {
        id,
        protections,
        events,
        main,
        limiter: RefCell::new(Limiter::new(Instant::now())),
        watchdog: RefCell::default(),
        ended: Cell::new(false),
    });
    let view = platform::View::open(host, &page, &core)?;
    let live = Rc::new(Live { view, core });
    PAGES.with_borrow_mut(|pages| pages.insert(id, live.clone()));
    // The address only now, once the platform's own settings are in place.
    if let Err(error) = live.view.load(policy::DOCUMENT) {
        close(id);
        return Err(OpenError::Failed(error.to_string()));
    }
    if live.core.protections.hold(Boundary::Watchdog) {
        watch(id, live.core.main.clone());
    }
    Ok(id)
}

/// What the platforms share of a page's view.
fn shape<'a>(builder: WebViewBuilder<'a>, core: &Rc<Core>, page: &Page) -> WebViewBuilder<'a> {
    let (html, libraries) = (page.html.clone(), page.libraries.clone());
    let protections = core.protections.clone();
    let gate = Gate::default();
    let gated = protections.hold(Boundary::Navigation);
    let (loaded, received) = (core.clone(), core.clone());
    let mut builder = builder
        .with_incognito(true)
        .with_focused(false)
        .with_devtools(false)
        .with_clipboard(false)
        .with_custom_protocol(policy::SCHEME.into(), move |_, request| {
            policy::serve(&request, &html, &libraries, &protections)
        })
        .with_navigation_handler(move |url| !gated || gate.allows(&url))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_permission_handler(|_| PermissionResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_on_page_load_handler(move |event, _| {
            if matches!(event, PageLoadEvent::Finished) && !loaded.ended.get() {
                (loaded.events)(loaded.id, Event::Loaded);
            }
        })
        .with_ipc_handler(move |request| receive(&received, request.into_body()));
    if !core.protections.hold(Boundary::OnlyHandler) {
        builder = builder.with_initialization_script("window.__TAURI_INTERNALS__ = {}");
    }
    builder
}

fn receive(core: &Core, text: String) {
    if core.ended.get() {
        return;
    }
    let verdict = if core.protections.hold(Boundary::MessageLimits) {
        core.limiter.borrow_mut().take(Instant::now(), text.len())
    } else {
        Verdict::Take
    };
    match verdict {
        Verdict::Take => (core.events)(core.id, Event::Message(text)),
        Verdict::TooLong => (core.events)(core.id, Event::MessageTooLong { bytes: text.len() }),
        Verdict::Flood => end(core.id, End::Flooded),
    }
}

/// Ends a page for a reason of the deck's, and says so once.
fn end(id: PageId, why: End) {
    let Some(page) = live(id) else { return };
    page.core.ended.set(true);
    page.view.end_process();
    take_down(&page);
    (page.core.events)(id, Event::Ended(why));
}

/// Hides an ended page now and drops its view later, outside its callbacks.
fn take_down(page: &Live) {
    page.view.set_visible(false);
    let id = page.core.id;
    (page.core.main)(Box::new(move || {
        let gone = PAGES.with_borrow_mut(|pages| pages.remove(&id));
        drop(gone);
    }));
}

/// Beats for one page until it is over.
fn watch(id: PageId, main: MainThread) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(watchdog::BEAT);
            let (done, beaten) = mpsc::channel();
            main(Box::new(move || {
                let _ = done.send(beat(id));
            }));
            // An error is a job the app dropped, so it is exiting.
            if !beaten.recv().unwrap_or(false) {
                return;
            }
        }
    });
}

/// One beat; whether the page goes on.
fn beat(id: PageId) -> bool {
    let Some(page) = live(id) else { return false };
    let beat = page.core.watchdog.borrow_mut().beat();
    match beat {
        Beat::Ask => page.view.ask(move || {
            if let Some(page) = live(id) {
                page.core.watchdog.borrow_mut().answered();
            }
        }),
        Beat::Wait => {}
        Beat::Hung => end(id, End::Unresponsive),
    }
    live(id).is_some()
}
