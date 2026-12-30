//! WebKitGTK. Every view gets its own web process, as each has its own context.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gtk::gio::ffi::GAsyncResult;
use gtk::glib::{self, translate::*};
use gtk::prelude::*;
use javascriptcore::ValueExt;
use webkit2gtk::{
    FileChooserRequestExt, SettingsExt, UserContentInjectedFrames, UserContentManagerExt,
    UserScript, UserScriptInjectionTime, WebViewExt, ffi,
};
use wry::{
    ProxyConfig, ProxyEndpoint, WebView, WebViewBuilder, WebViewBuilderExtUnix, WebViewExtUnix,
};

use crate::keys::Pressed;
use crate::limits::Said;
use crate::once::{self, Once};
use crate::protections::Boundary;
use crate::{Bounds, Core, End, Live, OpenError, Page, PageId, WORLD};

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
            meter: Meter::default(),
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
            let value = message.js_value();
            let text = value.as_ref().filter(|value| value.is_string());
            let text = text.map(|value| value.to_str());
            let said = match &text {
                Some(text) => Said::Text(text.len()),
                None => {
                    let number = value.as_ref().filter(|value| value.is_number());
                    Said::number(number.map(|value| value.to_double()))
                }
            };
            crate::receive(&received, said, || text.unwrap_or_default().into());
        });
        manager.register_script_message_handler_in_world("ipc", WORLD);
        if !core.protections.hold(Boundary::OnlyHandler) {
            manager.register_script_message_handler("ipc");
        }
        manager.add_script(&UserScript::for_world(
            &crate::courier(&core.protections),
            UserContentInjectedFrames::TopFrame,
            UserScriptInjectionTime::Start,
            WORLD,
            &[],
            &[],
        ));
        settings.set_enable_webrtc(!core.protections.hold(Boundary::WebRtc));
        settings.set_enable_fullscreen(!core.protections.hold(Boundary::Fullscreen));
        settings.set_enable_dns_prefetching(false);
        settings.set_enable_developer_extras(false);
        // On whatever else is: without hardware acceleration a transition ends the app.
        features_off(
            &settings,
            &[c"ViewTransitions", c"CrossDocumentViewTransitions"],
        );
        if core.protections.hold(Boundary::Clipboard) {
            // `#:~:text=`, with which an address, or `history.pushState`, selects a text.
            features_off(&settings, &[c"ScrollToTextFragment"]);
        }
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
        // A menu is a window of its own, and stays where its page is hidden.
        let shown = view.holder.clone();
        inner.connect_context_menu(move |_, _, _, _| !shown.is_visible());
        let shown = view.holder.clone();
        inner.connect_show_option_menu(move |_, _, _, _| !shown.is_visible());
        let shown = view.holder.clone();
        inner.connect_run_file_chooser(move |_, request| {
            if !shown.is_visible() {
                request.cancel();
            }
            !shown.is_visible()
        });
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
        // The holder stays hidden, and the view in it with that.
        inner.show();
        Ok(view)
    }

    /// Drops the requests [`FILTER`](crate::policy::FILTER) names, then calls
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
            FILTER_TRIES.set(3);
            compile_filter();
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
        if visible {
            // GTK keeps the size it last worked out for a widget, and a size given
            // to a hidden one does not make it work that out again.
            self.holder.queue_resize();
        } else {
            self.close_menus();
        }
    }

    /// Closes the menu of a `<select>`, or of the other mouse button, that is open
    /// in the page.
    fn close_menus(&self) {
        let page: gtk::Widget = self.webview.webview().upcast();
        for window in gtk::Window::list_toplevels() {
            let Ok(window) = window.downcast::<gtk::Window>() else {
                continue;
            };
            if window.attached_to().as_ref() != Some(&page) || !window.is_visible() {
                continue;
            }
            if let Some(menu) = window.child().and_downcast::<gtk::Menu>() {
                menu.popdown();
            } else {
                // WebKit's own list. It answers to Escape.
                send_key(&window, gtk::gdk::ffi::GDK_KEY_Escape as u32);
            }
        }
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

/// Turns off features of the engine, by the names WebKit has for them. It lets an app
/// do so since 2.42, and the app has to start on one that does not, so the functions
/// are looked up while running. Without them, or for a name that is not there, this
/// does nothing. `docs/develop/agent-page.md` has what that means for each.
fn features_off(settings: &webkit2gtk::Settings, off: &[&std::ffi::CStr]) {
    use std::ffi::{CStr, c_char, c_int, c_void};
    type All = unsafe extern "C" fn() -> *mut c_void;
    type Length = unsafe extern "C" fn(*mut c_void) -> usize;
    type Get = unsafe extern "C" fn(*mut c_void, usize) -> *mut c_void;
    type Name = unsafe extern "C" fn(*mut c_void) -> *const c_char;
    type Set = unsafe extern "C" fn(*mut ffi::WebKitSettings, *mut c_void, c_int);
    type Unref = unsafe extern "C" fn(*mut c_void);
    let find = |name: &CStr| {
        // SAFETY: looks a name up in the libraries this process has loaded.
        let found = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
        (!found.is_null()).then_some(found)
    };
    let (Some(all), Some(length), Some(get), Some(name), Some(set), Some(unref)) = (
        find(c"webkit_settings_get_all_features"),
        find(c"webkit_feature_list_get_length"),
        find(c"webkit_feature_list_get"),
        find(c"webkit_feature_get_identifier"),
        find(c"webkit_settings_set_feature_enabled"),
        find(c"webkit_feature_list_unref"),
    ) else {
        return;
    };
    // SAFETY: the signatures are those of WebKitFeature.h and WebKitSettings.h. The
    // list is the caller's, and what is in it is the list's.
    unsafe {
        let all: All = std::mem::transmute(all);
        let length: Length = std::mem::transmute(length);
        let get: Get = std::mem::transmute(get);
        let name: Name = std::mem::transmute(name);
        let set: Set = std::mem::transmute(set);
        let unref: Unref = std::mem::transmute(unref);
        let features = all();
        if features.is_null() {
            return;
        }
        for at in 0..length(features) {
            let feature = get(features, at);
            if off.contains(&CStr::from_ptr(name(feature))) {
                set(settings.to_glib_none().0, feature, 0);
            }
        }
        unref(features);
    }
}

/// Who waits for the filter: the page's view, and what goes on once it is there.
/// The compiled rules, whose one reference is kept as long as the app runs.
#[derive(Clone)]
struct Filter(*mut ffi::WebKitUserContentFilter);

thread_local! {
    static FILTER: RefCell<Once<Filter>> = const { RefCell::new(Once::Not) };
    /// Another process of the deck's that compiles them into the same file just then
    /// makes this one fail.
    static FILTER_TRIES: Cell<u32> = const { Cell::new(0) };
}

fn compile_filter() {
    FILTER_TRIES.set(FILTER_TRIES.get() - 1);
    // The user's own folder: WebKit maps what it compiled from there.
    let folder = glib::user_cache_dir().join("dot-agent-deck/page-filter");
    let rules = glib::Bytes::from_static(crate::policy::FILTER.as_bytes());
    // SAFETY: the store and the rules outlive the call, which holds its own
    // references.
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
}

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
    if filter.is_null() && FILTER_TRIES.get() > 0 {
        glib::timeout_add_local_once(Duration::from_millis(200), compile_filter);
        return;
    }
    once::finish(&FILTER, (!filter.is_null()).then_some(Filter(filter)));
}

/// Gives `widget` one press of a key.
fn send_key(widget: &impl IsA<gtk::Widget>, key: u32) {
    use gtk::gdk::ffi::*;
    let widget = widget.upcast_ref::<gtk::Widget>();
    let keyboard = widget
        .display()
        .default_seat()
        .and_then(|seat| seat.keyboard());
    let (Some(window), Some(keyboard)) = (widget.window(), keyboard) else {
        return;
    };
    // SAFETY: the event is ours, of the kind its fields are set for, and holds a
    // reference of its own to the window; freeing drops that.
    unsafe {
        let event = gdk_event_new(GDK_KEY_PRESS);
        let pressed = event.cast::<GdkEventKey>();
        (*pressed).window = window.to_glib_full();
        (*pressed).keyval = key;
        gdk_event_set_device(event, keyboard.to_glib_none().0);
        gtk::ffi::gtk_widget_event(widget.to_glib_none().0, event);
        gdk_event_free(event);
    }
}

#[cfg(feature = "test-openings")]
use crate::probe;

#[cfg(feature = "test-openings")]
impl View {
    pub(crate) fn end_call(&self) -> &'static str {
        "webkit_web_view_terminate_web_process"
    }

    pub(crate) fn is_visible(&self) -> bool {
        self.webview.webview().is_mapped()
    }

    pub(crate) fn click(&self, x: f64, y: f64) {
        self.click_with(1, x, y);
    }

    pub(crate) fn click_with(&self, number: u32, x: f64, y: f64) {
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
                (*button).button = number;
                if kind == GDK_BUTTON_RELEASE {
                    (*button).state = if number == 1 {
                        GDK_BUTTON1_MASK
                    } else {
                        GDK_BUTTON3_MASK
                    };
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

thread_local! {
    /// The pages that wait to be loaded. The first is being loaded.
    static LOADS: RefCell<VecDeque<PageId>> = const { RefCell::new(VecDeque::new()) };
}

/// Loads the page once the pages before it have their processes, or none was found
/// for one in time. WebKitGTK does not say which process a view's page runs in, and
/// starts it as the page is loaded. So one starts at a time, and the process that is
/// new then is taken for the page's.
pub(crate) fn load(page: &Live) {
    let first = LOADS.with_borrow_mut(|loads| {
        loads.push_back(page.core.id);
        loads.len() == 1
    });
    if first {
        load_first();
    }
}

fn load_first() {
    while let Some(id) = LOADS.with_borrow(|loads| loads.front().copied()) {
        if let Some(page) = crate::live(id) {
            let (meter, main) = (page.view.meter(), page.core.main.clone());
            let shared = page.core.shared.clone();
            let before: BTreeSet<Process> = web_processes().collect();
            *meter.0.lock().unwrap() = Runs::Starts;
            crate::begin(&page);
            std::thread::spawn(move || {
                meter.find(&before, &shared.over);
                main(Box::new(|| {
                    LOADS.with_borrow_mut(VecDeque::pop_front);
                    load_first();
                }));
            });
            return;
        }
        LOADS.with_borrow_mut(VecDeque::pop_front);
    }
}

/// Measures and ends one page's process, from any thread.
#[derive(Clone, Default)]
pub(crate) struct Meter(Arc<Mutex<Runs>>);

/// Where a page's process is.
#[derive(Clone, Copy, Default)]
enum Runs {
    /// The page was not loaded, or which process is its is not known.
    #[default]
    Nowhere,
    Starts,
    In(Process),
}

impl Meter {
    /// Looks for the one process that was not there `before` the page was loaded.
    /// Two are none: ending the wrong one would be worse than ending the page,
    /// which a page without a process to measure is.
    fn find(&self, before: &BTreeSet<Process>, over: &AtomicBool) {
        let mut tries_left = LOOKS;
        let mut found = Runs::Nowhere;
        while tries_left > 0 {
            let mut new = web_processes().filter(|process| !before.contains(process));
            if let Some(process) = new.next() {
                if new.next().is_none() {
                    found = Runs::In(process);
                }
                break;
            }
            // A page closed as it was loaded may never get one.
            tries_left = if over.load(Relaxed) {
                tries_left.min(LOOKS / 10) - 1
            } else {
                tries_left - 1
            };
            std::thread::sleep(LOOK);
        }
        *self.0.lock().unwrap() = found;
    }

    fn process(&self) -> Option<Process> {
        match *self.0.lock().unwrap() {
            Runs::In(process) => Some(process),
            Runs::Nowhere | Runs::Starts => None,
        }
    }

    #[cfg(feature = "test-openings")]
    pub(crate) fn pid(&self) -> Option<u32> {
        self.process()
            .filter(Process::runs)
            .map(|process| process.pid)
    }

    /// What the process has in memory and in swap.
    pub(crate) fn bytes(&self) -> Option<u64> {
        let process = self.process().filter(Process::runs)?;
        status(process.pid).map(|(_, _, bytes)| bytes)
    }

    pub(crate) fn kill(&self) {
        if let Some(process) = self.process().filter(Process::runs) {
            // SAFETY: a plain call, for a web process of ours that ran just now.
            unsafe { libc::kill(process.pid as i32, libc::SIGKILL) };
        }
    }

    /// Whether the page's process is over. One that is not known counts as over.
    pub(crate) fn gone(&self) -> bool {
        match *self.0.lock().unwrap() {
            Runs::Nowhere => true,
            Runs::Starts => false,
            Runs::In(process) => !process.runs(),
        }
    }
}

/// How often a process that starts is looked for, and how many times: 20 seconds.
const LOOK: Duration = Duration::from_millis(20);
const LOOKS: u32 = 1000;

/// A web process that descends from this one. A number is given again once its
/// process is gone, but not with the time it started.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Process {
    pid: u32,
    started: u64,
}

impl Process {
    fn read(pid: u32) -> Option<Self> {
        let (name, parent, _) = status(pid)?;
        // The kernel keeps fifteen bytes of a name.
        let is_page = name == "WebKitWebProces" && is_ours(parent);
        is_page.then_some(Self {
            pid,
            started: started(pid)?,
        })
    }

    fn runs(&self) -> bool {
        status(self.pid).is_some() && started(self.pid) == Some(self.started)
    }
}

/// When a process started, in the kernel's own ticks: the 22nd field of its
/// `stat`, whose second is a name with anything in it.
fn started(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, fields) = stat.rsplit_once(')')?;
    fields.split_whitespace().nth(19)?.parse().ok()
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
    let bytes = (resident + kilobytes("VmSwap:")?) * 1024;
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
        if let Some(parent) = self
            .holder
            .parent()
            .and_then(|parent| parent.downcast::<gtk::Container>().ok())
        {
            parent.remove(&self.holder);
        }
    }
}
