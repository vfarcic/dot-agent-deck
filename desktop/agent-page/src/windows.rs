//! WebView2. Each page has a data folder of its own, and so a browser process of
//! its own: that is what ending a page ends.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use webview2_com::{ExecuteScriptCompletedHandler, ProcessFailedEventHandler};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
use windows::core::w;
use wry::raw_window_handle::HasWindowHandle;
use wry::{
    Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows,
    dpi::{LogicalPosition, LogicalSize},
};

use crate::protections::Boundary;
use crate::{Bounds, Core, End, OpenError, Page};

/// The window a page is laid over.
pub type Host<'a> = &'a dyn HasWindowHandle;

pub(crate) struct View {
    /// Dropped before the folder, which the browser holds open.
    webview: WebView,
    browser: u32,
    _folder: Folder,
}

impl View {
    pub(crate) fn open(host: Host<'_>, page: &Page, core: &Rc<Core>) -> Result<Self, OpenError> {
        let failed = |error: String| OpenError::Failed(error);
        let folder = Folder::new(core.id.0).map_err(|error| failed(error.to_string()))?;
        let mut context = WebContext::new(Some(folder.0.clone()));
        // The first is what Wry passes when it is given no arguments of ours.
        let mut arguments =
            String::from("--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection");
        if core.protections.hold(Boundary::DeadProxy) {
            // Without the bypass list Chromium goes to loopback directly.
            arguments
                .push_str(" --proxy-server=http://127.0.0.1:1 --proxy-bypass-list=<-loopback>");
        }
        if core.protections.hold(Boundary::WebRtc) {
            arguments.push_str(" --force-webrtc-ip-handling-policy=disable_non_proxied_udp");
        }
        let base = WebViewBuilder::new_with_web_context(&mut context);
        let webview = crate::shape(base, core, page)
            .with_https_scheme(true)
            .with_additional_browser_args(arguments)
            .with_bounds(rect(page.bounds))
            .build_as_child(&host)
            .map_err(|error| failed(error.to_string()))?;
        let id = core.id;
        let mut browser = 0;
        // SAFETY: calls on the view just built, on its own thread.
        unsafe {
            let inner = webview.webview();
            inner
                .BrowserProcessId(&mut browser)
                .map_err(|error| failed(error.to_string()))?;
            let mut token = 0;
            inner
                .add_ProcessFailed(
                    &ProcessFailedEventHandler::create(Box::new(move |_, _| {
                        crate::end(id, End::Crashed);
                        Ok(())
                    })),
                    &mut token,
                )
                .map_err(|error| failed(error.to_string()))?;
        }
        Ok(Self {
            webview,
            browser,
            _folder: folder,
        })
    }

    pub(crate) fn load(&self, url: &str) -> wry::Result<()> {
        self.webview.load_url(url)
    }

    /// Calls `answered` once the page's script yields.
    pub(crate) fn ask(&self, answered: impl Fn() + 'static) {
        let done = ExecuteScriptCompletedHandler::create(Box::new(move |_, _| {
            answered();
            Ok(())
        }));
        // SAFETY: a call on the view's own thread.
        unsafe {
            let _ = self.webview.webview().ExecuteScript(w!("1"), &done);
        }
    }

    pub(crate) fn end_process(&self) {
        // SAFETY: the pid is this page's own browser process, which the view
        // keeps alive, so it is not another's by now.
        unsafe {
            if let Ok(process) = OpenProcess(PROCESS_TERMINATE, false, self.browser) {
                let _ = TerminateProcess(process, 1);
                let _ = CloseHandle(process);
            }
        }
    }

    #[cfg(feature = "test-openings")]
    pub(crate) fn process_id(&self) -> Option<u32> {
        Some(self.browser)
    }

    pub(crate) fn set_bounds(&self, bounds: Bounds) {
        let _ = self.webview.set_bounds(rect(bounds));
    }

    pub(crate) fn set_visible(&self, visible: bool) {
        let _ = self.webview.set_visible(visible);
    }
}

/// The browser's data folder, which holds nothing of a private view's page and
/// goes with it.
struct Folder(PathBuf);

impl Folder {
    fn new(page: u64) -> std::io::Result<Self> {
        let name = format!("dot-agent-deck-page-{}-{page}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&folder)?;
        Ok(Self(folder))
    }
}

impl Drop for Folder {
    /// The browser lets go of its files a moment after it ends.
    fn drop(&mut self) {
        let folder = std::mem::take(&mut self.0);
        std::thread::spawn(move || {
            for _ in 0..20 {
                if std::fs::remove_dir_all(&folder).is_ok() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        });
    }
}

fn rect(bounds: Bounds) -> Rect {
    Rect {
        position: LogicalPosition::new(bounds.x, bounds.y).into(),
        size: LogicalSize::new(bounds.width, bounds.height).into(),
    }
}
