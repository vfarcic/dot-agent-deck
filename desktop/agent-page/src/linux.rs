//! WebKitGTK. Every view gets its own web process, as each has its own context.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gtk::gio::ffi::GAsyncResult;
use gtk::glib::{self, translate::*};
use gtk::prelude::*;
use javascriptcore::ValueExt;
use webkit2gtk::{SettingsExt, UserContentManagerExt, WebViewExt, ffi};
use wry::{
    ProxyConfig, ProxyEndpoint, WebView, WebViewBuilder, WebViewBuilderExtUnix, WebViewExtUnix,
};

use crate::keys::Pressed;
use crate::once::{self, Once};
use crate::protections::Boundary;
use crate::{Bounds, Core, End, OpenError, Page};

pub use gtk::Overlay;

/// The overlay the app's own webview is the base of ([`overlay_over`]).
pub type Host<'a> = &'a Overlay;

/// Calls `ended` when the process of the app's own webview is gone, which the app
/// is not told of otherwise. Its pages are over it still.
pub fn watch_app(view: &webkit2gtk::WebView, ended: impl Fn() + 'static) {
    view.connect_web_process_terminated(move |_, _| ended());
}

/// Puts `view`, the app's own webview, into an overlay that pages can be laid
/// over, in the place it had in its box.
pub fn overlay_over(view: &impl IsA<gtk::Widget>) -> Option<gtk::Overlay> {
    let parent = view.parent()?.downcast::<gtk::Box>().ok()?;
    parent.remove(view);
    let overlay = gtk::Overlay::new();
    overlay.add(view);
    parent.pack_start(&overlay, true, true, 0);
    overlay.show_all();
    // Out of its box it lost the keyboard, which the window then has for nobody.
    view.grab_focus();
    Some(overlay)
}

/// What takes a text of a page's script.
pub(crate) const HANDLER: &str = "window.webkit.messageHandlers.ipc";

/// A selection is a clipboard of its own here.
pub(crate) const GUARD: &str = include_str!("selection.js");

pub(crate) struct View {
    webview: WebView,
    meter: Meter,
    /// Holds the view at its place: an overlay lays a child out by its margins.
    holder: gtk::Box,
}

impl View {
    pub(crate) fn open(host: Host<'_>, page: &Page, core: &Rc<Core>) -> Result<Self, OpenError> {
        let meter = Meter::new(core.id.0);
        let mut builder = crate::shape(WebViewBuilder::new(), core, page);
        if core.protections.hold(Boundary::DeadProxy) {
            builder = builder.with_proxy_config(ProxyConfig::Http(ProxyEndpoint {
                host: "127.0.0.1".into(),
                port: "1".into(),
            }));
        }
        let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
        holder.set_halign(gtk::Align::Start);
        holder.set_valign(gtk::Align::Start);
        host.add_overlay(&holder);
        let webview = match builder.build_gtk(&holder) {
            Ok(webview) => webview,
            Err(error) => {
                host.remove(&holder);
                return Err(OpenError::Failed(error.to_string()));
            }
        };
        let view = Self {
            webview,
            meter,
            holder,
        };
        let inner = view.webview.webview();
        let (Some(settings), Some(manager)) =
            (WebViewExt::settings(&inner), inner.user_content_manager())
        else {
            return Err(OpenError::Unprotected(
                "This page has scripts, and the web engine did not let DOT Deck restrict it.",
            ));
        };
        let received = core.clone();
        manager.connect_script_message_received(Some("ipc"), move |_, message| {
            // Only a string is read: writing an object out as text runs over all
            // of it, and one nested in itself has no end.
            let text = message.js_value().filter(|value| value.is_string());
            let text = text.map(|value| value.to_str());
            let bytes = text.as_ref().map(|text| text.len());
            crate::receive(&received, bytes, || text.unwrap_or_default().into());
        });
        manager.register_script_message_handler("ipc");
        settings.set_enable_webrtc(!core.protections.hold(Boundary::WebRtc));
        settings.set_enable_fullscreen(!core.protections.hold(Boundary::Fullscreen));
        settings.set_enable_dns_prefetching(false);
        settings.set_enable_developer_extras(false);
        // Without a graphics card, drawing a canvas through OpenGL took one chart of
        // 50,000 values to 800 MiB, and a page with two more drawings past its limit.
        // WebKitGTK has had this since 2.46.
        let canvas = "enable-2d-canvas-acceleration";
        if settings.find_property(canvas).is_some() {
            settings.set_property(canvas, false);
        }
        // The sandbox already keeps `alert` and its kin from showing; were one to
        // ask, no dialog of the page's opens over the app.
        inner.connect_script_dialog(|_, _| true);
        let id = core.id;
        inner.connect_web_process_terminated(move |_, _| crate::end(id, End::Crashed));
        inner.connect_key_press_event(move |_, event| {
            let held = |mask| event.state().contains(mask);
            let key = event.keyval();
            let character = key.to_unicode();
            let taken = (character.is_some() || key == gtk::gdk::keys::constants::F6)
                && crate::pressed(
                    id,
                    Pressed {
                        character,
                        command: held(gtk::gdk::ModifierType::CONTROL_MASK),
                        alt: held(gtk::gdk::ModifierType::MOD1_MASK),
                        shift: held(gtk::gdk::ModifierType::SHIFT_MASK),
                    },
                );
            taken.into()
        });
        view.set_bounds(page.bounds);
        view.holder.show_all();
        Ok(view)
    }

    /// Drops every request by [`FILTER`](crate::policy::FILTER), then calls
    /// `ready` with whether that is in place. WebKitGTK looks up the name in a
    /// `<link rel=dns-prefetch>` past the policy and the proxy, and its setting
    /// against that does nothing since 2.48.
    pub(crate) fn filter(&self, ready: impl Fn(bool) + 'static) {
        let Some(manager) = self.webview.webview().user_content_manager() else {
            return ready(false);
        };
        let add = move |filter: Option<&Filter>| {
            if let Some(Filter(filter)) = filter {
                // SAFETY: a live filter, of which the manager takes a reference.
                unsafe {
                    ffi::webkit_user_content_manager_add_filter(manager.to_glib_none().0, *filter)
                };
            }
            ready(filter.is_some());
        };
        once::want(&FILTER, add, || {
            // The user's own folder: WebKit maps what it compiled from there.
            let folder = glib::user_cache_dir().join("dot-agent-deck/page-filter");
            let rules = glib::Bytes::from_static(crate::policy::FILTER.as_bytes());
            // SAFETY: the store and the rules outlive the call, which holds its
            // own references.
            unsafe {
                let store = ffi::webkit_user_content_filter_store_new(folder.to_glib_none().0);
                ffi::webkit_user_content_filter_store_save(
                    store,
                    c"page".as_ptr(),
                    rules.to_glib_none().0,
                    std::ptr::null_mut(),
                    Some(filtered),
                    std::ptr::null_mut(),
                );
                glib::gobject_ffi::g_object_unref(store.cast());
            }
        });
    }

    pub(crate) fn load(&self, url: &str) -> wry::Result<()> {
        self.webview.load_url(url)
    }

    /// Runs a script of the deck's, and calls `answered` once it has run. Not
    /// through Wry, which drops the callback of a script it is given before the
    /// page has loaded.
    pub(crate) fn run(&self, script: &str, answered: impl Fn() + 'static) {
        let nothing: Option<&gtk::gio::Cancellable> = None;
        self.webview
            .webview()
            .evaluate_javascript(script, None, None, nothing, move |_| answered());
    }

    pub(crate) fn end_process(&self) -> bool {
        self.webview.webview().terminate_web_process();
        true
    }

    pub(crate) fn meter(&self) -> Meter {
        self.meter.clone()
    }

    pub(crate) fn refresh(&self) {}

    pub(crate) fn set_bounds(&self, bounds: Bounds) {
        let pixels = |length: f64| length.round().max(0.0) as i32;
        self.holder.set_margin_start(pixels(bounds.x));
        self.holder.set_margin_top(pixels(bounds.y));
        self.holder
            .set_size_request(pixels(bounds.width), pixels(bounds.height));
    }

    pub(crate) fn set_visible(&self, visible: bool) {
        self.holder.set_visible(visible);
    }

    pub(crate) fn set_zoom(&self, factor: f64) {
        self.webview.webview().set_zoom_level(factor);
    }

    pub(crate) fn focus(&self) {
        self.webview.webview().grab_focus();
    }

    pub(crate) fn has_keyboard(&self) -> bool {
        self.webview.webview().is_focus()
    }
}

/// Who waits for the filter: the page's view, and what goes on once it is there.
/// The compiled rules, whose one reference is kept as long as the app runs.
#[derive(Clone)]
struct Filter(*mut ffi::WebKitUserContentFilter);

thread_local!(static FILTER: RefCell<Once<Filter>> = const { RefCell::new(Once::Not) });

unsafe extern "C" fn filtered(
    store: *mut glib::gobject_ffi::GObject,
    result: *mut GAsyncResult,
    _: glib::ffi::gpointer,
) {
    // SAFETY: WebKit calls this on the main thread with the store, and hands over
    // one reference to the filter.
    let filter = unsafe {
        ffi::webkit_user_content_filter_store_save_finish(
            store.cast(),
            result,
            std::ptr::null_mut(),
        )
    };
    once::finish(&FILTER, (!filter.is_null()).then_some(Filter(filter)));
}

#[cfg(feature = "test-openings")]
use crate::probe;

#[cfg(feature = "test-openings")]
impl View {
    pub(crate) fn end_call(&self) -> &'static str {
        "webkit_web_view_terminate_web_process"
    }

    pub(crate) fn click(&self, x: f64, y: f64) {
        use gtk::gdk::ffi::*;
        let view = self.webview.webview();
        let window = view.window().expect("a page on the screen");
        let seat = view.display().default_seat().expect("a seat");
        let mouse = seat.pointer().expect("a mouse");
        for kind in [GDK_BUTTON_PRESS, GDK_BUTTON_RELEASE] {
            // SAFETY: the event is ours, of the kind its fields are set for, and
            // holds a reference of its own to the window; freeing drops that.
            unsafe {
                let event = gdk_event_new(kind);
                let button = event.cast::<GdkEventButton>();
                (*button).window = window.to_glib_full();
                (*button).time = (glib::monotonic_time() / 1000) as u32;
                ((*button).x, (*button).y) = (x, y);
                ((*button).x_root, (*button).y_root) = (x, y);
                (*button).button = 1;
                if kind == GDK_BUTTON_RELEASE {
                    (*button).state = GDK_BUTTON1_MASK;
                }
                gdk_event_set_device(event, mouse.to_glib_none().0);
                gtk::ffi::gtk_main_do_event(event);
                gdk_event_free(event);
            }
        }
    }

    pub(crate) fn press(&self, key: probe::Key) {
        use gtk::gdk::ffi::*;
        let view = self.webview.webview();
        let window = view.window().expect("a page on the screen");
        let seat = view.display().default_seat().expect("a seat");
        let keyboard = seat.keyboard().expect("a keyboard");
        let (value, held) = match key {
            // SAFETY: a table of numbers.
            probe::Key::Command(character) => (
                unsafe { gdk_unicode_to_keyval(character as u32) },
                GDK_CONTROL_MASK,
            ),
            probe::Key::F6 => (GDK_KEY_F6 as u32, 0),
        };
        for kind in [GDK_KEY_PRESS, GDK_KEY_RELEASE] {
            // SAFETY: as in `click`.
            unsafe {
                let event = gdk_event_new(kind);
                let key = event.cast::<GdkEventKey>();
                (*key).window = window.to_glib_full();
                (*key).time = (glib::monotonic_time() / 1000) as u32;
                (*key).keyval = value;
                (*key).state = held;
                gdk_event_set_device(event, keyboard.to_glib_none().0);
                gtk::ffi::gtk_main_do_event(event);
                gdk_event_free(event);
            }
        }
    }

    pub(crate) fn copy_all(&self) {
        for command in ["SelectAll", "Copy"] {
            self.webview.webview().execute_editing_command(command);
        }
    }
}

/// Which processes are pages'. WebKitGTK does not say which one a view's page
/// runs in, but it starts them in the order the pages load, each with a rising
/// number on its command line, so the oldest unclaimed one is the page's that has
/// waited longest.
struct Claims {
    waiting: BTreeSet<u64>,
    known: BTreeSet<u32>,
}

static CLAIMS: Mutex<Claims> = Mutex::new(Claims {
    waiting: BTreeSet::new(),
    known: BTreeSet::new(),
});

/// Measures and ends one page's process, from any thread.
#[derive(Clone)]
pub(crate) struct Meter {
    page: u64,
    process: Arc<Mutex<Option<u32>>>,
}

impl Meter {
    /// Made before the page's view is, so its process is not there yet.
    fn new(page: u64) -> Self {
        let mut claims = CLAIMS.lock().unwrap();
        if claims.waiting.is_empty() {
            claims.known = web_processes().map(|process| process.pid).collect();
        }
        claims.waiting.insert(page);
        Self {
            page,
            process: Arc::default(),
        }
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        let mut process = self.process.lock().unwrap();
        if let Some(pid) = process.filter(|pid| Process::read(*pid).is_some()) {
            return Some(pid);
        }
        let mut claims = CLAIMS.lock().unwrap();
        // Waiting again, where the engine changed processes for the page.
        claims.waiting.insert(self.page);
        if claims.waiting.first() != Some(&self.page) {
            return None;
        }
        let unclaimed = web_processes().filter(|process| !claims.known.contains(&process.pid));
        let pid = unclaimed.min_by_key(|process| process.number)?.pid;
        claims.known.insert(pid);
        claims.waiting.remove(&self.page);
        *process = Some(pid);
        *process
    }

    /// What the process has in memory and in swap.
    pub(crate) fn bytes(&self) -> Option<u64> {
        Process::read(self.pid()?).map(|process| process.bytes)
    }

    pub(crate) fn kill(&self) {
        if let Some(pid) = self.pid() {
            // SAFETY: a plain call, for a web process of ours that ran just now.
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        }
    }

    fn forget(&self) {
        CLAIMS.lock().unwrap().waiting.remove(&self.page);
    }
}

/// A web process that descends from this one.
struct Process {
    pid: u32,
    number: u64,
    bytes: u64,
}

impl Process {
    fn read(pid: u32) -> Option<Self> {
        let (name, parent, bytes) = status(pid)?;
        // The kernel keeps fifteen bytes of a name.
        if name != "WebKitWebProces" || !is_ours(parent) {
            return None;
        }
        let line = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        let number = line.split(|byte| *byte == 0).nth(1);
        let number = number.and_then(|number| std::str::from_utf8(number).ok()?.parse().ok());
        Some(Self {
            pid,
            number: number.unwrap_or(0),
            bytes,
        })
    }
}

/// The name, the parent and the memory of a running process.
fn status(pid: u32) -> Option<(String, u32, u64)> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let field = |name: &str| {
        let line = status.lines().find_map(|line| line.strip_prefix(name))?;
        line.split_whitespace().next()
    };
    let kilobytes = |name| field(name).and_then(|number| number.parse::<u64>().ok());
    // One that ended and was not collected yet has no memory left to report.
    let resident = kilobytes("VmRSS:")?;
    let bytes = (resident + kilobytes("VmSwap:").unwrap_or(0)) * 1024;
    Some((field("Name:")?.into(), field("PPid:")?.parse().ok()?, bytes))
}

fn is_ours(mut pid: u32) -> bool {
    while pid > 1 {
        if pid == std::process::id() {
            return true;
        }
        let Some((_, parent, _)) = status(pid) else {
            return false;
        };
        pid = parent;
    }
    false
}

fn web_processes() -> impl Iterator<Item = Process> {
    let processes = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    let pids = processes.filter_map(|entry| entry.file_name().to_str()?.parse().ok());
    pids.filter_map(Process::read)
}

impl Drop for View {
    fn drop(&mut self) {
        self.meter.forget();
        if let Some(parent) = self
            .holder
            .parent()
            .and_then(|parent| parent.downcast::<gtk::Container>().ok())
        {
            parent.remove(&self.holder);
        }
    }
}
