//! WKWebView. What is private API here is used only where the object answers to
//! it; where it does not, the page is not opened. The app is not distributed
//! through the App Store, whose review is what refuses private API.

use std::ffi::{CStr, c_char};
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{MainThreadMarker, msg_send, sel};
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectNSKeyValueCoding, NSString, ns_string};
use objc2_web_kit::{WKWebView, WKWebViewConfiguration, WKWebsiteDataStore};
use wry::raw_window_handle::HasWindowHandle;
use wry::{
    Rect, WebView, WebViewBuilder, WebViewBuilderExtDarwin, WebViewBuilderExtMacos,
    WebViewExtMacOS,
    dpi::{LogicalPosition, LogicalSize},
};

use crate::protections::Boundary;
use crate::{Bounds, Core, End, OpenError, Page};

/// The window a page is laid over.
pub type Host<'a> = &'a dyn HasWindowHandle;

/// What ends the page's process now, looping or not. WebKit has no public call
/// for it, and both of these are private.
#[derive(Clone, Copy)]
enum EndProcess {
    KillAndResetState,
    Kill,
}

impl EndProcess {
    fn of(view: &WKWebView) -> Option<Self> {
        if view.respondsToSelector(sel!(_killWebContentProcessAndResetState)) {
            Some(Self::KillAndResetState)
        } else if view.respondsToSelector(sel!(_killWebContentProcess)) {
            Some(Self::Kill)
        } else {
            None
        }
    }
}

pub(crate) struct View {
    webview: WebView,
    inner: Retained<WKWebView>,
    end_process: EndProcess,
}

impl View {
    pub(crate) fn open(host: Host<'_>, page: &Page, core: &Rc<Core>) -> Result<Self, OpenError> {
        let Some(mtm) = MainThreadMarker::new() else {
            return Err(OpenError::Failed("not on the main thread".into()));
        };
        let protections = &core.protections;
        // SAFETY: plain calls on the main thread, on objects just made.
        let config = unsafe {
            let config = WKWebViewConfiguration::new(mtm);
            let store = WKWebsiteDataStore::nonPersistentDataStore(mtm);
            if protections.hold(Boundary::DeadProxy) {
                let proxy = store
                    .respondsToSelector(sel!(setProxyConfigurations:))
                    .then(dead_proxy)
                    .flatten()
                    .ok_or(OpenError::Unprotected(
                        "This page has scripts. DOT Deck shows pages with scripts on macOS 14 or \
                         later, because older versions cannot keep them off the network.",
                    ))?;
                let proxies = NSArray::from_retained_slice(&[proxy]);
                store.setValue_forKey(Some(&proxies), ns_string!("proxyConfigurations"));
            }
            config.setWebsiteDataStore(&store);
            if protections.hold(Boundary::WebRtc) {
                // Private, and WebKit has neither a public switch nor a policy
                // directive for WebRTC, whose UDP does not go through a proxy.
                let preferences = config.preferences();
                if !preferences.respondsToSelector(sel!(_setPeerConnectionEnabled:)) {
                    return Err(OpenError::Unprotected(
                        "This page has scripts, and DOT Deck cannot keep them off the network on \
                         this version of macOS.",
                    ));
                }
                let () = msg_send![&*preferences, _setPeerConnectionEnabled: false];
            }
            config
        };
        let id = core.id;
        let webview = crate::shape(WebViewBuilder::new(), core, page)
            .with_webview_configuration(config)
            .with_on_web_content_process_terminate_handler(move || crate::end(id, End::Crashed))
            .with_bounds(rect(page.bounds))
            .build_as_child(&host)
            .map_err(|error| OpenError::Failed(error.to_string()))?;
        let inner: Retained<WKWebView> = Retained::into_super(webview.webview());
        let Some(end_process) = EndProcess::of(&inner) else {
            return Err(OpenError::Unprotected(
                "This page has scripts, and DOT Deck cannot stop a page that hangs on this version \
                 of macOS.",
            ));
        };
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
        Ok(Self {
            webview,
            inner,
            end_process,
        })
    }

    pub(crate) fn load(&self, url: &str) -> wry::Result<()> {
        self.webview.load_url(url)
    }

    /// Calls `answered` once the page's script yields. Not through Wry, which
    /// drops the callback of a script it is given before the page has loaded.
    pub(crate) fn ask(&self, answered: impl Fn() + 'static) {
        let done = RcBlock::new(move |_: *mut AnyObject, _: *mut NSError| answered());
        // SAFETY: called on the main thread; the block is copied by WebKit.
        unsafe {
            self.inner
                .evaluateJavaScript_completionHandler(&NSString::from_str("1"), Some(&done));
        }
    }

    pub(crate) fn end_process(&self) {
        // SAFETY: `open` found the view answers to it; it takes nothing and
        // returns nothing.
        unsafe {
            match self.end_process {
                EndProcess::KillAndResetState => {
                    msg_send![&*self.inner, _killWebContentProcessAndResetState]
                }
                EndProcess::Kill => msg_send![&*self.inner, _killWebContentProcess],
            }
        }
    }

    #[cfg(feature = "test-openings")]
    pub(crate) fn process_id(&self) -> Option<u32> {
        if !self.inner.respondsToSelector(sel!(_webProcessIdentifier)) {
            return None;
        }
        // SAFETY: private, a `pid_t` getter; checked just above.
        let pid: i32 = unsafe { msg_send![&*self.inner, _webProcessIdentifier] };
        u32::try_from(pid).ok().filter(|pid| *pid != 0)
    }

    pub(crate) fn set_bounds(&self, bounds: Bounds) {
        let _ = self.webview.set_bounds(rect(bounds));
    }

    pub(crate) fn set_visible(&self, visible: bool) {
        let _ = self.webview.set_visible(visible);
    }
}

fn rect(bounds: Bounds) -> Rect {
    Rect {
        position: LogicalPosition::new(bounds.x, bounds.y).into(),
        size: LogicalSize::new(bounds.width, bounds.height).into(),
    }
}

/// A proxy where nothing listens. Looked up while running rather than through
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
