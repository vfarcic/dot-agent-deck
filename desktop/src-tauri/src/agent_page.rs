//! PRD #3038: the views of agents' pages with scripts, as the app's document
//! drives them. The views and all that holds such a page are the `agent-page`
//! crate's; this gives the app commands for them, tells the document what
//! happens to a page (`desktop://agent-page`), and ends every page with the
//! document that opened it.
//!
//! The document's half is `desktop/src/lib/agentPageNative.ts`. What a page
//! *says* goes through here as text, unread: the document asks the user about it.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::time::Duration;

use agent_page::{Bounds, End, Event, Libraries, MainThread, OpenError, Page, PageId, Shortcut};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, Webview, WebviewWindow};

use crate::ensure_main_webview;

// The crate's tests can open a page with its protections off. An app that is built
// to be used must not be able to: `tauri build` fails here if it could. A test of
// the whole workspace turns that on for every crate in it, and builds no such app.
const _: () = assert!(
    tauri::is_dev() || !agent_page::TEST_OPENINGS,
    "the app is built with agent-page's `test-openings`"
);

/// What a page may load from `lib/`, embedded by `build.rs`.
static LIBRARIES: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/page_libraries.in"));

/// Which document of the main webview is there. A page the last one asked for must
/// not open over the next, which knows nothing of it.
static DOCUMENT: AtomicU64 = AtomicU64::new(0);

/// What the main thread knows of the open pages.
struct Pages {
    /// The app's own zoom, which its pages are drawn with.
    zoom: f64,
    /// Where the document wants each page.
    places: HashMap<PageId, Place>,
    #[cfg(target_os = "linux")]
    overlay: Option<agent_page::Overlay>,
}

thread_local! {
    static PAGES: RefCell<Pages> = RefCell::new(Pages {
        zoom: 1.0,
        places: HashMap::new(),
        #[cfg(target_os = "linux")]
        overlay: None,
    });
}

/// A place in the document, in its CSS pixels.
#[derive(Debug, Clone, Copy, Deserialize)]
pub(crate) struct Place {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Place {
    /// In the window's own logical pixels, which the document's are not when the
    /// app is zoomed.
    fn at(self, zoom: f64) -> Bounds {
        Bounds {
            x: self.x * zoom,
            y: self.y * zoom,
            width: self.width * zoom,
            height: self.height * zoom,
        }
    }

    /// Whether a window could have it. A layout gives no other, and the window
    /// systems make their own of what is not a number or past what they count to.
    fn checked(self) -> Result<Self, String> {
        const FAR: f64 = 100_000.0;
        let near = |side: f64| side.abs() <= FAR;
        let long = |side: f64| (0.0..=FAR).contains(&side);
        if near(self.x) && near(self.y) && long(self.width) && long(self.height) {
            Ok(self)
        } else {
            Err("this is no place in the app's window".into())
        }
    }
}

/// Why a page was not opened: `AgentPageOpenError` in the document.
#[derive(Debug, Serialize)]
pub(crate) struct Refusal {
    kind: &'static str,
    detail: String,
}

impl From<String> for Refusal {
    fn from(detail: String) -> Self {
        Self {
            kind: "failed",
            detail,
        }
    }
}

impl From<OpenError> for Refusal {
    fn from(error: OpenError) -> Self {
        let kind = match &error {
            OpenError::Unprotected(_) => "unprotected",
            OpenError::TooMany => "too-many",
            OpenError::Failed(_) => "failed",
        };
        let detail = match error {
            // The document says that it could not be opened itself.
            OpenError::Failed(why) => why,
            error => error.to_string(),
        };
        Self { kind, detail }
    }
}

/// What happened to a page: `AgentPageEvent` in the document.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Told {
    page_id: String,
    #[serde(flatten)]
    what: What,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum What {
    Loaded,
    Message { message: String },
    Ended(Why),
    NotEnded(Why),
    Key { key: Key },
    Left,
    StillRunning,
    Gone,
}

#[derive(Clone, Debug, Serialize)]
struct Why {
    reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<&'static str>,
}

/// A key as the document's own handlers read one.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Key {
    key: &'static str,
    code: &'static str,
    ctrl_key: bool,
    meta_key: bool,
    shift_key: bool,
}

impl What {
    fn of(event: Event) -> Self {
        match event {
            Event::Loaded => Self::Loaded,
            Event::Message(message) => Self::Message { message },
            Event::Ended(end) => Self::Ended(why(end)),
            Event::NotEnded(end) => Self::NotEnded(why(end)),
            Event::StillRunning => Self::StillRunning,
            Event::Gone => Self::Gone,
            Event::LostKeyboard | Event::Shortcut(Shortcut::Leave) => Self::Left,
            Event::Shortcut(Shortcut::ZoomIn) => Self::key("=", "Equal"),
            Event::Shortcut(Shortcut::ZoomOut) => Self::key("-", "Minus"),
            Event::Shortcut(Shortcut::ZoomReset) => Self::key("0", "Digit0"),
            Event::Shortcut(Shortcut::NewAgent) => Self::key("n", "KeyN"),
        }
    }

    /// The app reads Control and Command alike.
    fn key(key: &'static str, code: &'static str) -> Self {
        Self::Key {
            key: Key {
                key,
                code,
                ctrl_key: true,
                meta_key: false,
                shift_key: false,
            },
        }
    }
}

fn why(end: End) -> Why {
    let (reason, detail) = match end {
        End::Unresponsive => ("unresponsive", None),
        End::Flooded => ("flooded", None),
        End::MessageTooLong => ("message-too-long", None),
        End::TooMuchMemory => ("too-much-memory", None),
        End::Crashed => ("crashed", None),
        End::Unprotected(why) => ("unprotected", Some(why)),
    };
    Why { reason, detail }
}

/// Runs `job` on the main thread, where every view lives, and answers with what it
/// answered. For an async command: one that ran on the main thread itself would
/// wait there for its own job, and WebView2 makes no view inside a callback.
async fn on_main<T: Send + 'static>(
    app: &AppHandle,
    job: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (send, answer) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let _ = send.send(job());
    })
    .map_err(|error| error.to_string())?;
    answer.await.map_err(|_| "the app is closing".into())
}

/// Has the main thread run a job later, and not at once where this is called there.
fn later(app: &AppHandle) -> MainThread {
    let app = app.clone();
    Arc::new(move |job| {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = app.run_on_main_thread(job);
        });
    })
}

fn page_id(id: &str) -> Result<PageId, String> {
    id.parse().map_err(|_| "no page has that id".into())
}

fn libraries() -> Libraries {
    Arc::new(|name| {
        let found = LIBRARIES.iter().find(|(file, _)| *file == name);
        found.map(|(_, script)| Cow::Borrowed(*script))
    })
}

/// What a page does, passed on to the document.
fn happened(app: &AppHandle, id: PageId, event: Event) {
    if matches!(event, Event::Ended(_) | Event::NotEnded(_)) {
        PAGES.with_borrow_mut(|pages| pages.places.remove(&id));
    }
    let what = What::of(event);
    if matches!(what, What::Left)
        && let Some(window) = app.get_webview_window("main")
    {
        let webview: &Webview = window.as_ref();
        let _ = webview.set_focus();
    }
    let told = Told {
        page_id: id.to_string(),
        what,
    };
    let _ = app.emit("desktop://agent-page", told);
}

fn open(app: &AppHandle, html: String, place: Place) -> Result<PageId, Refusal> {
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| Refusal::from("the app's window is gone".to_string()))?;
    let zoom = PAGES.with_borrow(|pages| pages.zoom);
    let page = Page {
        html,
        libraries: libraries(),
        bounds: place.at(zoom),
    };
    let told = app.clone();
    let events = move |id, event| happened(&told, id, event);
    #[cfg(target_os = "linux")]
    let id = {
        let _ = window;
        let overlay = PAGES.with_borrow(|pages| pages.overlay.clone());
        let overlay = overlay.ok_or_else(|| {
            Refusal::from("DOT Deck's window has no place for a page".to_string())
        })?;
        agent_page::open(&overlay, page, later(app), events)?
    };
    #[cfg(not(target_os = "linux"))]
    let id = agent_page::open(&window, page, later(app), events)?;
    agent_page::set_zoom(id, zoom);
    PAGES.with_borrow_mut(|pages| pages.places.insert(id, place));
    Ok(id)
}

/// Opens a page over the document at `bounds`, and answers with its id.
#[tauri::command]
pub(crate) async fn desktop_agent_page_open(
    webview: Webview,
    html: String,
    bounds: Place,
) -> Result<String, Refusal> {
    ensure_main_webview(&webview)?;
    let bounds = bounds.checked()?;
    let document = DOCUMENT.load(SeqCst);
    // A page that was closed just now makes room in a moment.
    for _ in 0..40 {
        let (app, html) = (webview.app_handle().clone(), html.clone());
        let opened = on_main(webview.app_handle(), move || {
            if DOCUMENT.load(SeqCst) != document {
                return Err(Refusal::from("the app was reloaded".to_string()));
            }
            match open(&app, html, bounds) {
                Err(refusal) if refusal.kind == "too-many" && agent_page::ending() > 0 => Ok(None),
                opened => opened.map(Some),
            }
        })
        .await??;
        if let Some(id) = opened {
            return Ok(id.to_string());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(OpenError::TooMany.into())
}

#[tauri::command]
pub(crate) async fn desktop_agent_page_set_bounds(
    webview: Webview,
    page_id: String,
    bounds: Place,
) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    let id = self::page_id(&page_id)?;
    let bounds = bounds.checked()?;
    on_main(webview.app_handle(), move || {
        let zoom = PAGES.with_borrow_mut(|pages| {
            let place = pages.places.get_mut(&id)?;
            *place = bounds;
            Some(pages.zoom)
        });
        if let Some(zoom) = zoom {
            agent_page::set_bounds(id, bounds.at(zoom));
        }
    })
    .await
}

/// A page covers whatever the document draws in its place, so the document hides
/// it while something else is to be seen there.
#[tauri::command]
pub(crate) async fn desktop_agent_page_set_visible(
    webview: Webview,
    page_id: String,
    visible: bool,
) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    let id = self::page_id(&page_id)?;
    on_main(webview.app_handle(), move || {
        agent_page::set_visible(id, visible)
    })
    .await
}

/// Puts the keyboard in a page. F6 there brings it back.
#[tauri::command]
pub(crate) async fn desktop_agent_page_focus(
    webview: Webview,
    page_id: String,
) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    let id = self::page_id(&page_id)?;
    on_main(webview.app_handle(), move || agent_page::focus(id)).await
}

/// Tells a page's bridge something. A page can read all that this says.
#[tauri::command]
pub(crate) async fn desktop_agent_page_tell(
    webview: Webview,
    page_id: String,
    message: String,
) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    let id = self::page_id(&page_id)?;
    on_main(webview.app_handle(), move || agent_page::tell(id, &message)).await
}

/// Ends a page. Where its process runs on, the event says so.
#[tauri::command]
pub(crate) async fn desktop_agent_page_close(
    webview: Webview,
    page_id: String,
) -> Result<(), String> {
    ensure_main_webview(&webview)?;
    let id = self::page_id(&page_id)?;
    on_main(webview.app_handle(), move || {
        agent_page::close(id);
        PAGES.with_borrow_mut(|pages| pages.places.remove(&id));
    })
    .await
}

/// Makes the app's window ready for pages, as it starts.
pub(crate) fn prepare(window: &WebviewWindow, zoom: f64) {
    PAGES.with_borrow_mut(|pages| pages.zoom = zoom);
    // macOS tells the app of a web process that ends itself, through Tauri.
    #[cfg(not(target_os = "macos"))]
    let _ = window.with_webview(|webview| {
        #[cfg(target_os = "linux")]
        {
            let view = webview.inner();
            agent_page::watch_app(&view, document_ended);
            // Without one, opening a page is refused and says so.
            let overlay = agent_page::overlay_over(&view);
            PAGES.with_borrow_mut(|pages| pages.overlay = overlay);
        }
        #[cfg(windows)]
        agent_page::watch_app(&webview.controller(), document_ended);
    });
    #[cfg(target_os = "macos")]
    let _ = window;
}

/// The app is drawn at another zoom, and its pages with it.
pub(crate) fn zoomed(app: &AppHandle, zoom: f64) {
    let _ = app.run_on_main_thread(move || {
        // Not while they are borrowed: what a view does then can end its page.
        let places = PAGES.with_borrow_mut(|pages| {
            pages.zoom = zoom;
            pages.places.clone()
        });
        for (id, place) in places {
            agent_page::set_zoom(id, zoom);
            agent_page::set_bounds(id, place.at(zoom));
        }
    });
}

/// The document that opened the pages is gone, or the app is about to be. Each page
/// ends with it: its place, and whoever would answer for it, went too. On the main
/// thread.
pub(crate) fn document_ended() {
    DOCUMENT.fetch_add(1, SeqCst);
    agent_page::close_all();
    PAGES.with_borrow_mut(|pages| pages.places.clear());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(event: Event) -> serde_json::Value {
        serde_json::to_value(Told {
            page_id: "7".into(),
            what: What::of(event),
        })
        .unwrap()
    }

    #[test]
    fn the_document_is_told_in_its_own_words() {
        for (event, expected) in [
            (Event::Loaded, r#"{"pageId":"7","kind":"loaded"}"#),
            (
                Event::Message("{\"type\":\"send\"}".into()),
                r#"{"pageId":"7","kind":"message","message":"{\"type\":\"send\"}"}"#,
            ),
            (
                Event::Ended(End::TooMuchMemory),
                r#"{"pageId":"7","kind":"ended","reason":"too-much-memory"}"#,
            ),
            (
                Event::NotEnded(End::Unresponsive),
                r#"{"pageId":"7","kind":"not-ended","reason":"unresponsive"}"#,
            ),
            (
                Event::Ended(End::Unprotected("why")),
                r#"{"pageId":"7","kind":"ended","reason":"unprotected","detail":"why"}"#,
            ),
            (
                Event::Shortcut(Shortcut::NewAgent),
                r#"{"pageId":"7","kind":"key","key":{"key":"n","code":"KeyN","ctrlKey":true,"metaKey":false,"shiftKey":false}}"#,
            ),
            (
                Event::Shortcut(Shortcut::Leave),
                r#"{"pageId":"7","kind":"left"}"#,
            ),
            (Event::LostKeyboard, r#"{"pageId":"7","kind":"left"}"#),
            (
                Event::StillRunning,
                r#"{"pageId":"7","kind":"still-running"}"#,
            ),
            (Event::Gone, r#"{"pageId":"7","kind":"gone"}"#),
        ] {
            let expected: serde_json::Value = serde_json::from_str(expected).unwrap();
            assert_eq!(told(event), expected);
        }
    }

    #[test]
    fn a_refusal_says_which_kind_it_is() {
        let refusal = |error: OpenError| serde_json::to_value(Refusal::from(error)).unwrap();
        assert_eq!(
            refusal(OpenError::Unprotected("Needs macOS 14.")),
            serde_json::json!({"kind": "unprotected", "detail": "Needs macOS 14."})
        );
        assert_eq!(refusal(OpenError::TooMany)["kind"], "too-many");
        assert_eq!(
            refusal(OpenError::Failed("no view".into())),
            serde_json::json!({"kind": "failed", "detail": "no view"})
        );
    }

    #[test]
    fn a_page_keeps_its_place_in_a_zoomed_app() {
        let place = Place {
            x: 10.0,
            y: 20.0,
            width: 300.0,
            height: 200.0,
        };
        let expected = Bounds {
            x: 15.0,
            y: 30.0,
            width: 450.0,
            height: 300.0,
        };
        assert_eq!(place.at(1.5), expected);
    }

    #[test]
    fn a_place_no_window_has_is_refused() {
        let place = |x, y, width, height| {
            let place = Place {
                x,
                y,
                width,
                height,
            };
            place.checked().is_ok()
        };
        assert!(place(-20.5, 0.0, 0.0, 4000.0));
        for (x, width) in [
            (f64::NAN, 1.0),
            (f64::INFINITY, 1.0),
            (1e9, 1.0),
            (0.0, -1.0),
            (0.0, f64::NAN),
            (0.0, 1e300),
        ] {
            assert!(!place(x, 0.0, width, 1.0), "{x} {width}");
            assert!(!place(0.0, x, 1.0, width), "{x} {width}");
        }
    }

    /// What is embedded is what the list says, under its licence. None is where the
    /// npm packages are not installed, which `build.rs` lets a test build be.
    #[test]
    fn an_embedded_library_carries_its_licence() {
        let listed = dot_agent_deck::page_libraries::PAGE_LIBRARIES;
        assert!(LIBRARIES.is_empty() || LIBRARIES.len() == listed.len());
        for ((file, script), library) in LIBRARIES.iter().zip(listed) {
            assert_eq!(*file, library.file);
            let script = std::str::from_utf8(script).unwrap();
            let (notice, _) = script.split_once("*/").expect("a comment first");
            let title = format!("{} {}\n", library.package, library.version());
            assert!(notice.contains(&title), "{file}");
            assert!(notice.contains("Copyright"), "{file}");
            assert!(
                !notice.contains("Licence: ."),
                "{file}: a package without a licence"
            );
        }
    }
}
