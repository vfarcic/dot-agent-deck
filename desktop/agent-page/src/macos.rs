//! WKWebView. What is private API here is used only where the object answers to
//! it; where it does not, the page is not opened or goes without, as the table in
//! `docs/develop/agent-page.md` says. The app is not distributed through the App
//! Store, whose review is what refuses private API.

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_char};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use block2::RcBlock;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
#[cfg(feature = "test-openings")]
use objc2_foundation::NSPoint;
use objc2_foundation::{
    NSArray, NSError, NSNumber, NSObject, NSObjectNSKeyValueCoding, NSString, NSUTF8StringEncoding,
    ns_string,
};
use objc2_web_kit::{
    WKContentRuleList, WKContentRuleListStore, WKContentWorld, WKPreferences, WKScriptMessage,
    WKScriptMessageHandler, WKUserContentController, WKUserScript, WKUserScriptInjectionTime,
    WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
};
use wry::raw_window_handle::HasWindowHandle;
use wry::{
    Rect, WebView, WebViewBuilder, WebViewBuilderExtDarwin, WebViewBuilderExtMacos,
    WebViewExtMacOS,
    dpi::{LogicalPosition, LogicalSize},
};

use crate::keys::Pressed;
use crate::limits::Said;
use crate::needs::{self, Has};
use crate::once::{self, Once};
use crate::protections::Boundary;
use crate::{Bounds, Core, End, Live, OpenError, Page, PageId, WORLD};

/// The window a page is laid over.
pub type Host<'a> = &'a dyn HasWindowHandle;

pub(crate) fn load(page: &Live) {
    crate::begin(page);
}

thread_local! {
    static RULES: RefCell<Once<Retained<WKContentRuleList>>> = const { RefCell::new(Once::Not) };
}

/// What ends the page's process now, looping or not. WebKit has no public call
/// for it, and both of these are private.
#[derive(Clone, Copy)]
enum EndProcess {
    KillAndResetState,
    Kill,
}

impl EndProcess {
    fn there_is() -> Option<Self> {
        let view = WKWebView::class();
        if view.responds_to(sel!(_killWebContentProcessAndResetState)) {
            Some(Self::KillAndResetState)
        } else if view.responds_to(sel!(_killWebContentProcess)) {
            Some(Self::Kill)
        } else {
            None
        }
    }
}

/// Looks for each thing a page needs, before any of them is used.
fn has() -> Has {
    let store = WKWebsiteDataStore::class();
    let configuration = AnyClass::get(c"_WKWebsiteDataStoreConfiguration");
    Has {
        proxy: store.responds_to(sel!(setProxyConfigurations:)) && dead_proxy().is_some(),
        end_process: EndProcess::there_is().is_some(),
        process_id: WKWebView::class().responds_to(sel!(_webProcessIdentifier)),
        preconnect: store.responds_to(sel!(_initWithConfiguration:))
            && configuration.is_some_and(|class| {
                class.responds_to(sel!(initNonPersistentConfiguration))
                    && class.responds_to(sel!(setAllowsServerPreconnect:))
            }),
        webrtc: WKPreferences::class().responds_to(sel!(_setPeerConnectionEnabled:)),
    }
}

/// What this system needs beside `guard.js`.
pub(crate) const GUARD: &str = "";

pub(crate) struct View {
    webview: WebView,
    inner: Retained<WKWebView>,
    end_process: EndProcess,
    meter: Meter,
    /// Sees the keys pressed in the app's windows until it is removed.
    keys: Option<Retained<AnyObject>>,
    /// The view of the app's window that holds the page while it is shown.
    parent: Retained<AnyObject>,
    bounds: Cell<Bounds>,
}

impl View {
    pub(crate) fn open(host: Host<'_>, page: &Page, core: &Rc<Core>) -> Result<Self, OpenError> {
        let Some(mtm) = MainThreadMarker::new() else {
            return Err(OpenError::Failed("not on the main thread".into()));
        };
        if let Some(why) = needs::refusal(has()) {
            return Err(OpenError::Unprotected(why));
        }
        let missing = || OpenError::Failed("WebKit changed while the app ran".into());
        let end_process = EndProcess::there_is().ok_or_else(missing)?;
        let protections = &core.protections;
        // SAFETY: plain calls on the main thread, on objects just made.
        let config = unsafe {
            let config = WKWebViewConfiguration::new(mtm);
            let store = if protections.hold(Boundary::Preconnect) {
                store_without_preconnect(mtm).ok_or_else(missing)?
            } else {
                WKWebsiteDataStore::nonPersistentDataStore(mtm)
            };
            if protections.hold(Boundary::DeadProxy) {
                let proxy = dead_proxy().ok_or_else(missing)?;
                let proxies = NSArray::from_retained_slice(&[proxy]);
                store.setValue_forKey(Some(&proxies), ns_string!("proxyConfigurations"));
            }
            config.setWebsiteDataStore(&store);
            let preferences = config.preferences();
            // Private. What keeps names from being looked up before Safari 18.4;
            // from there on `filter` does, and this does nothing.
            if protections.hold(Boundary::Filter)
                && preferences.respondsToSelector(sel!(_setDNSPrefetchingEnabled:))
            {
                let () = msg_send![&*preferences, _setDNSPrefetchingEnabled: false];
            }
            if protections.hold(Boundary::WebRtc) {
                // Private. The policy has nothing against WebRTC, whose UDP does not
                // go through a proxy.
                let () = msg_send![&*preferences, _setPeerConnectionEnabled: false];
            }
            if protections.hold(Boundary::OwnDrawing) {
                draw_in_own_process(&preferences);
            }
            config
        };
        let id = core.id;
        let webview = crate::shape(WebViewBuilder::new(), core, page)
            .with_webview_configuration(config)
            .with_on_web_content_process_terminate_handler(move || crate::end(id, End::Crashed))
            .with_bounds(rect(page.bounds))
            .with_visible(false)
            .build_as_child(&host)
            .map_err(|error| OpenError::Failed(error.to_string()))?;
        let inner: Retained<WKWebView> = Retained::into_super(webview.webview());
        // SAFETY: plain calls on the main thread. The controller keeps the
        // receiver, and is the view's own.
        unsafe {
            let receiver = Receiver::new(core.clone(), mtm);
            let receiver = ProtocolObject::from_ref(&*receiver);
            let world = WKContentWorld::worldWithName(&NSString::from_str(WORLD), mtm);
            let scripts = inner.configuration().userContentController();
            scripts.addScriptMessageHandler_contentWorld_name(receiver, &world, ns_string!("ipc"));
            if !protections.hold(Boundary::OnlyHandler) {
                scripts.addScriptMessageHandler_name(receiver, ns_string!("ipc"));
            }
            scripts.addUserScript(
                &WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                    WKUserScript::alloc(mtm),
                    &NSString::from_str(&crate::courier(protections)),
                    WKUserScriptInjectionTime::AtDocumentStart,
                    true,
                    &world,
                ),
            );
        }
        if protections.hold(Boundary::Fullscreen) {
            // Wry turns it on.
            // SAFETY: a public setter, on the main thread.
            unsafe {
                inner
                    .configuration()
                    .preferences()
                    .setElementFullscreenEnabled(false);
            }
        }
        // SAFETY: a plain getter, on the main thread.
        let parent: Option<Retained<AnyObject>> = unsafe { msg_send![&*inner, superview] };
        let parent = parent.ok_or_else(|| OpenError::Failed("the window has no view".into()))?;
        let view = Self {
            keys: watch_keys(id, &inner),
            webview,
            inner,
            end_process,
            meter: Meter::default(),
            parent,
            bounds: Cell::new(page.bounds),
        };
        view.set_visible(false);
        Ok(view)
    }

    /// Drops the requests [`FILTER`](crate::policy::FILTER) names, then calls
    /// `ready` with whether that is in place. Public, and on macOS 26 what stops
    /// `<link rel=dns-prefetch>` looking a name up past the policy and the proxy.
    pub(crate) fn filter(&self, ready: impl Fn(bool) + 'static) {
        // SAFETY: plain calls on the main thread; the block is copied by WebKit,
        // and is given a rule list or null.
        unsafe {
            let Some(store) = WKContentRuleListStore::defaultStore(self.inner.mtm()) else {
                return ready(false);
            };
            let rules = self.inner.configuration().userContentController();
            let add = move |list: Option<&Retained<WKContentRuleList>>| {
                if let Some(list) = list {
                    rules.addContentRuleList(list);
                }
                ready(list.is_some());
            };
            once::want(&RULES, add, || {
                let compiled = RcBlock::new(|list: *mut WKContentRuleList, _: *mut NSError| {
                    once::finish(&RULES, Retained::retain(list));
                });
                store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
                    Some(ns_string!("dot-agent-deck-page")),
                    Some(&NSString::from_str(crate::policy::FILTER)),
                    Some(&compiled),
                );
            });
        }
    }

    pub(crate) fn load(&self, url: &str) -> wry::Result<()> {
        self.webview.load_url(url)
    }

    /// Runs a script of the deck's, and calls `answered` once it has run. Not
    /// through Wry, which drops the callback of a script it is given before the
    /// page has loaded.
    pub(crate) fn run(&self, script: &str, answered: impl Fn() + 'static) {
        let done = RcBlock::new(move |_: *mut AnyObject, _: *mut NSError| answered());
        // SAFETY: called on the main thread; the block is copied by WebKit.
        unsafe {
            self.inner
                .evaluateJavaScript_completionHandler(&NSString::from_str(script), Some(&done));
        }
    }

    pub(crate) fn end_process(&self) -> bool {
        // While WebKit still says which it is.
        self.refresh();
        // SAFETY: `has` found the view answers to it; it takes nothing and
        // returns nothing.
        unsafe {
            match self.end_process {
                EndProcess::KillAndResetState => {
                    let () = msg_send![&*self.inner, _killWebContentProcessAndResetState];
                }
                EndProcess::Kill => {
                    let () = msg_send![&*self.inner, _killWebContentProcess];
                }
            }
        }
        true
    }

    pub(crate) fn meter(&self) -> Meter {
        self.meter.clone()
    }

    /// Tells the meter which process the page runs in, which WebKit says on the
    /// main thread alone and which is none until the process has started.
    pub(crate) fn refresh(&self) {
        // SAFETY: private, a `pid_t` getter `has` found the view answers to.
        let pid: i32 = unsafe { msg_send![&*self.inner, _webProcessIdentifier] };
        self.meter.is_in(pid);
    }

    /// Wry reads the window the view is in, which a hidden one is not.
    pub(crate) fn set_bounds(&self, bounds: Bounds) {
        self.bounds.set(bounds);
        if self.has_window() {
            let _ = self.webview.set_bounds(rect(bounds));
        }
    }

    /// A hidden page is not in the window at all. WebKit makes a page that calls
    /// `focus` the one the window's keys go to, hidden or not: on macOS 26 one took
    /// the keyboard before it was ever shown.
    pub(crate) fn set_visible(&self, visible: bool) {
        if visible && !self.has_window() {
            // SAFETY: a plain call on the main thread, on a view that is held.
            unsafe {
                let () = msg_send![&*self.parent, addSubview: &*self.inner];
            }
            self.set_bounds(self.bounds.get());
        }
        let _ = self.webview.set_visible(visible);
        if !visible {
            // SAFETY: as above. The crate holds the view beside its parent.
            unsafe {
                let () = msg_send![&*self.inner, removeFromSuperview];
            }
        }
    }

    fn has_window(&self) -> bool {
        self.window().is_some()
    }

    fn window(&self) -> Option<Retained<AnyObject>> {
        // SAFETY: a plain getter, on the main thread.
        unsafe { msg_send![&*self.inner, window] }
    }

    pub(crate) fn set_zoom(&self, factor: f64) {
        let _ = self.webview.zoom(factor);
    }

    pub(crate) fn focus(&self) {
        // Wry reads the window here as well.
        if self.has_window() {
            let _ = self.webview.focus();
        }
    }

    pub(crate) fn has_keyboard(&self) -> bool {
        self.window()
            .is_some_and(|window| has_keyboard(&window, &self.inner))
    }
}

impl Drop for View {
    fn drop(&mut self) {
        if let (Some(keys), Some(event)) = (self.keys.take(), AnyClass::get(c"NSEvent")) {
            // SAFETY: what `watch_keys` was given, removed once.
            unsafe {
                let () = msg_send![event, removeMonitor: &*keys];
            }
        }
    }
}

/// Whether the view a window's keys go to is `page`, or in it.
fn has_keyboard(window: &AnyObject, page: &WKWebView) -> bool {
    // SAFETY: AppKit's own getters, on the main thread. What gets a window's keys
    // may be the window, which is in no view.
    unsafe {
        let first: Option<Retained<NSObject>> = msg_send![window, firstResponder];
        first.is_some_and(|first| {
            first.respondsToSelector(sel!(isDescendantOf:))
                && msg_send![&*first, isDescendantOf: page]
        })
    }
}

/// Takes the app's keys while the page has the keyboard. AppKit asks a monitor
/// ahead of the window, and so ahead of the page.
fn watch_keys(id: PageId, page: &Retained<WKWebView>) -> Option<Retained<AnyObject>> {
    const KEY_DOWN: u64 = 1 << 10;
    const SHIFT: usize = 1 << 17;
    const CONTROL: usize = 1 << 18;
    const OPTION: usize = 1 << 19;
    const COMMAND: usize = 1 << 20;
    const F6: u16 = 97;
    let page = page.clone();
    let taken = move |event: &AnyObject| {
        // SAFETY: getters of a key event, on the main thread.
        unsafe {
            let window: Option<Retained<AnyObject>> = msg_send![event, window];
            if !window.is_some_and(|window| has_keyboard(&window, &page)) {
                return false;
            }
            let code: u16 = msg_send![event, keyCode];
            let held: usize = msg_send![event, modifierFlags];
            let types: Option<Retained<NSString>> = msg_send![event, charactersIgnoringModifiers];
            let character = types.and_then(|types| types.to_string().chars().next());
            if character.is_none() && code != F6 {
                return false;
            }
            crate::pressed(
                id,
                Pressed {
                    character: character.filter(|_| code != F6),
                    command: held & (CONTROL | COMMAND) != 0,
                    alt: held & OPTION != 0,
                    shift: held & SHIFT != 0,
                },
            )
        }
    };
    let monitor = RcBlock::new(move |event: NonNull<AnyObject>| -> *mut AnyObject {
        // SAFETY: AppKit gives the monitor a live event.
        if taken(unsafe { event.as_ref() }) {
            std::ptr::null_mut()
        } else {
            event.as_ptr()
        }
    });
    let event = AnyClass::get(c"NSEvent")?;
    // SAFETY: AppKit copies the block, and answers what `removeMonitor:` takes.
    unsafe { msg_send![event, addLocalMonitorForEventsMatchingMask: KEY_DOWN, handler: &*monitor] }
}

#[cfg(feature = "test-openings")]
impl View {
    pub(crate) fn end_call(&self) -> &'static str {
        match self.end_process {
            EndProcess::KillAndResetState => "_killWebContentProcessAndResetState",
            EndProcess::Kill => "_killWebContentProcess",
        }
    }

    pub(crate) fn is_visible(&self) -> bool {
        // SAFETY: a plain getter, on the main thread.
        let hidden: bool = unsafe { msg_send![&*self.inner, isHiddenOrHasHiddenAncestor] };
        !hidden && self.has_window()
    }

    /// The memory of the process that WebKit draws the canvases of all views in,
    /// where there is one.
    pub(crate) fn shared_drawing(&self) -> Option<u64> {
        let getter = sel!(_gpuProcessIdentifier);
        if !self.inner.respondsToSelector(getter) {
            return None;
        }
        // SAFETY: private, a `pid_t` getter the view answers to.
        let pid: i32 = unsafe { msg_send![&*self.inner, _gpuProcessIdentifier] };
        (pid > 0)
            .then(|| usage(pid))
            .flatten()
            .map(|usage| usage.ri_phys_footprint)
    }

    pub(crate) fn click(&self, x: f64, y: f64) {
        const PRESSED: usize = 1;
        const RELEASED: usize = 2;
        let event = AnyClass::get(c"NSEvent").expect("AppKit");
        let nowhere: Option<&AnyObject> = None;
        for kind in [PRESSED, RELEASED] {
            // SAFETY: AppKit's own ways to make a mouse event and hand it to a
            // view, on the main thread.
            unsafe {
                let window: Option<Retained<AnyObject>> = msg_send![&*self.inner, window];
                let window = window.expect("a page in a window");
                let number: isize = msg_send![&*window, windowNumber];
                let here = NSPoint::new(x, y);
                let place: NSPoint = msg_send![&*self.inner, convertPoint: here, toView: nowhere];
                let event: Option<Retained<AnyObject>> = msg_send![
                    event,
                    mouseEventWithType: kind,
                    location: place,
                    modifierFlags: 0usize,
                    timestamp: 0f64,
                    windowNumber: number,
                    context: nowhere,
                    eventNumber: 0isize,
                    clickCount: 1isize,
                    pressure: 1f32,
                ];
                let event = event.expect("a mouse event");
                if kind == PRESSED {
                    let () = msg_send![&*self.inner, mouseDown: &*event];
                } else {
                    let () = msg_send![&*self.inner, mouseUp: &*event];
                }
            }
        }
    }

    /// Through the app, as a key of the keyboard's comes.
    pub(crate) fn press(&self, key: crate::probe::Key) {
        const KEY_DOWN: usize = 10;
        const COMMAND: usize = 1 << 20;
        let (types, code, held) = match key {
            crate::probe::Key::Command(character) => (character.to_string(), 0u16, COMMAND),
            // What AppKit says F6 types.
            crate::probe::Key::F6 => ("\u{f709}".to_string(), 97, 0),
        };
        let types = NSString::from_str(&types);
        let nowhere: Option<&AnyObject> = None;
        // SAFETY: AppKit's own ways to make a key event and to hand it to the app,
        // on the main thread.
        unsafe {
            let window: Option<Retained<AnyObject>> = msg_send![&*self.inner, window];
            let number: isize = msg_send![&*window.expect("a page in a window"), windowNumber];
            let event: Option<Retained<AnyObject>> = msg_send![
                AnyClass::get(c"NSEvent").expect("AppKit"),
                keyEventWithType: KEY_DOWN,
                location: NSPoint::new(0.0, 0.0),
                modifierFlags: held,
                timestamp: 0f64,
                windowNumber: number,
                context: nowhere,
                characters: &*types,
                charactersIgnoringModifiers: &*types,
                isARepeat: false,
                keyCode: code,
            ];
            let app: Retained<AnyObject> = msg_send![
                AnyClass::get(c"NSApplication").expect("AppKit"),
                sharedApplication
            ];
            let () = msg_send![&*app, postEvent: &*event.expect("a key event"), atStart: false];
        }
    }

    pub(crate) fn copy_all(&self) {
        let sender: Option<&AnyObject> = None;
        // SAFETY: the actions the menu items and their keys send.
        unsafe {
            let () = msg_send![&*self.inner, selectAll: sender];
            let () = msg_send![&*self.inner, copy: sender];
        }
    }
}

/// Has WebKit draw canvases in the page's own process, where [`Meter`] sees what they
/// take. Private, and where it is missing they are drawn as in Safari.
fn draw_in_own_process(preferences: &WKPreferences) {
    let class = WKPreferences::class();
    if !class.metaclass().responds_to(sel!(_features))
        || !class.responds_to(sel!(_setEnabled:forFeature:))
    {
        return;
    }
    // SAFETY: WebKit's `WKPreferencesPrivate.h` and `_WKFeature.h`: a list of
    // objects, each with a `key`, and a setter that takes one of them.
    unsafe {
        let features: Option<Retained<NSArray<NSObject>>> = msg_send![class, _features];
        for feature in features.iter().flatten() {
            if !feature.respondsToSelector(sel!(key)) {
                return;
            }
            let key: Option<Retained<NSString>> = msg_send![&*feature, key];
            if key.is_some_and(|key| key.to_string() == "UseGPUProcessForCanvasRenderingEnabled") {
                let () = msg_send![preferences, _setEnabled: false, forFeature: &*feature];
            }
        }
    }
}

/// Measures and ends one page's process, from any thread.
#[derive(Clone, Default)]
pub(crate) struct Meter(Arc<Mutex<Option<Process>>>);

/// A process number is given again once its process is gone, but not with the time
/// that one started.
#[derive(Clone, Copy)]
struct Process {
    pid: i32,
    started: u64,
}

/// What the system says of a process that runs.
fn usage(pid: i32) -> Option<libc::rusage_info_v4> {
    // SAFETY: a struct of numbers, of the kind asked for.
    unsafe {
        let mut usage: libc::rusage_info_v4 = std::mem::zeroed();
        let read = libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, (&raw mut usage).cast());
        (read == 0).then_some(usage)
    }
}

impl Meter {
    /// WebKit says on the main thread that the page runs in `pid`, or in none for 0.
    fn is_in(&self, pid: i32) {
        let mut process = self.0.lock().unwrap();
        if pid <= 0 || process.is_some_and(|process| process.pid == pid) {
            return;
        }
        *process = usage(pid).map(|usage| Process {
            pid,
            started: usage.ri_proc_start_abstime,
        });
    }

    /// The page's process, and what the system says of it.
    fn process(&self) -> Option<(i32, libc::rusage_info_v4)> {
        let process = (*self.0.lock().unwrap())?;
        let usage = usage(process.pid)?;
        (usage.ri_proc_start_abstime == process.started).then_some((process.pid, usage))
    }

    #[cfg(feature = "test-openings")]
    pub(crate) fn knows(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }

    #[cfg(feature = "test-openings")]
    pub(crate) fn pid(&self) -> Option<u32> {
        self.process()?.0.try_into().ok()
    }

    /// What Activity Monitor calls the process's memory: its own, compressed or not.
    pub(crate) fn bytes(&self) -> Option<u64> {
        self.process().map(|(_, usage)| usage.ri_phys_footprint)
    }

    pub(crate) fn kill(&self) {
        if let Some((pid, _)) = self.process() {
            // SAFETY: a plain call, for the page's process as measured just now.
            // Where it is not allowed, the main thread ends it through WebKit.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }

    /// Whether the page's process is over. One that is not known counts as over.
    pub(crate) fn gone(&self) -> bool {
        self.process().is_none()
    }
}

define_class!(
    /// Takes a page's messages.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Rc<Core>]
    struct Receiver;

    unsafe impl NSObjectProtocol for Receiver {}

    unsafe impl WKScriptMessageHandler for Receiver {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _: &WKUserContentController, message: &WKScriptMessage) {
            // SAFETY: a getter, on the main thread.
            let body = unsafe { message.body() };
            let text = body.downcast_ref::<NSString>();
            let said = match text {
                Some(text) => Said::Text(text.lengthOfBytesUsingEncoding(NSUTF8StringEncoding)),
                None => Said::number(
                    body.downcast_ref::<NSNumber>()
                        .map(|number| number.as_f64()),
                ),
            };
            crate::receive(self.ivars(), said, || {
                text.map(|text| text.to_string()).unwrap_or_default()
            });
        }
    }
);

impl Receiver {
    fn new(core: Rc<Core>, mtm: MainThreadMarker) -> Retained<Self> {
        let receiver = Self::alloc(mtm).set_ivars(core);
        // SAFETY: `NSObject`'s own `init`.
        unsafe { msg_send![super(receiver), init] }
    }
}

fn rect(bounds: Bounds) -> Rect {
    Rect {
        position: LogicalPosition::new(bounds.x, bounds.y).into(),
        size: LogicalSize::new(bounds.width, bounds.height).into(),
    }
}

/// A store that keeps nothing, for pages that connect nowhere ahead of a request.
/// WebKit does that for a link it is given or one that is pressed, and the dead
/// proxy did not stop it on macOS 26. Private API, there since macOS 10.15.4.
fn store_without_preconnect(mtm: MainThreadMarker) -> Option<Retained<WKWebsiteDataStore>> {
    let class = AnyClass::get(c"_WKWebsiteDataStoreConfiguration")?;
    // SAFETY: `has` found the three selectors, with the signatures of WebKit's
    // `_WKWebsiteDataStoreConfiguration.h` and `WKWebsiteDataStorePrivate.h`.
    unsafe {
        let configuration: Allocated<NSObject> = msg_send![class, alloc];
        let configuration: Retained<NSObject> =
            msg_send![configuration, initNonPersistentConfiguration];
        let () = msg_send![&*configuration, setAllowsServerPreconnect: false];
        let store = WKWebsiteDataStore::alloc(mtm);
        Some(msg_send![store, _initWithConfiguration: &*configuration])
    }
}

/// A proxy where normally nothing listens. Looked up while running rather than through
/// Wry's `mac-proxy`, which links the function: macOS 13 does not have it, and
/// the whole app would then not start there.
fn dead_proxy() -> Option<Retained<NSObject>> {
    type Endpoint = unsafe extern "C" fn(*const c_char, *const c_char) -> *mut NSObject;
    type HttpConnect = unsafe extern "C" fn(*mut NSObject, *mut NSObject) -> *mut NSObject;
    const NETWORK: &CStr = c"/System/Library/Frameworks/Network.framework/Network";
    // SAFETY: the signatures are those of <Network/endpoint.h> and
    // <Network/proxy_config.h>. Both return an object the caller owns.
    unsafe {
        let network = libc::dlopen(NETWORK.as_ptr(), libc::RTLD_LAZY);
        if network.is_null() {
            return None;
        }
        let endpoint = libc::dlsym(network, c"nw_endpoint_create_host".as_ptr());
        let connect = libc::dlsym(network, c"nw_proxy_config_create_http_connect".as_ptr());
        if endpoint.is_null() || connect.is_null() {
            return None;
        }
        let endpoint: Endpoint = std::mem::transmute(endpoint);
        let connect: HttpConnect = std::mem::transmute(connect);
        let nowhere = Retained::from_raw(endpoint(c"127.0.0.1".as_ptr(), c"1".as_ptr()))?;
        Retained::from_raw(connect(
            Retained::as_ptr(&nowhere).cast_mut(),
            std::ptr::null_mut(),
        ))
    }
}
