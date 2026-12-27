//! WebView2. Each page has a data folder of its own, and so a browser process of
//! its own: that is what ending a page ends.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use webview2_com::{
    ExecuteScriptCompletedHandler, ProcessFailedEventHandler, WebMessageReceivedEventHandler,
    take_pwstr,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};
use windows::core::{PWSTR, w};
use wry::raw_window_handle::HasWindowHandle;
use wry::{
    Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows,
    dpi::{LogicalPosition, LogicalSize},
};
#[cfg(feature = "test-openings")]
use {
    webview2_com::CallDevToolsProtocolMethodCompletedHandler,
    windows::core::{HSTRING, PCWSTR},
};

use crate::protections::Boundary;
use crate::{Bounds, Core, End, OpenError, Page};

/// The window a page is laid over.
pub type Host<'a> = &'a dyn HasWindowHandle;

/// How a page's script sends a text.
pub(crate) const BRIDGE: &str = "Object.defineProperty(window, 'ipc', { value: Object.freeze({ \
     postMessage: (text) => window.chrome.webview.postMessage(text) }) });";

/// What this system needs beside `guard.js`.
pub(crate) const GUARD: &str = "";

pub(crate) struct View {
    /// Dropped before the folder, which the browser holds open.
    webview: WebView,
    meter: Meter,
    _folder: Folder,
}

const NO_WEBRTC: &str = "for (const name of Object.getOwnPropertyNames(window)) \
     if (/^(webkit)?RTC/.test(name)) \
     Object.defineProperty(window, name, { value: undefined, writable: false, configurable: false });";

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
        let mut base = WebViewBuilder::new_with_web_context(&mut context);
        if core.protections.hold(Boundary::WebRtc) {
            // Chromium has no policy directive against WebRTC, and its switch
            // `--force-webrtc-ip-handling-policy` did not stop WebView2 (runtime of
            // 2026-12-27). So a script takes it away, in every frame.
            base = base.with_initialization_script_for_main_only(NO_WEBRTC, false);
        }
        let webview = crate::shape(base, core, page)
            .with_https_scheme(true)
            .with_additional_browser_args(arguments)
            .with_bounds(rect(page.bounds))
            .build_as_child(&host)
            .map_err(|error| failed(error.to_string()))?;
        let id = core.id;
        let meter = Meter::new(&webview).map_err(|error| failed(error.to_string()))?;
        // SAFETY: calls on the view just built, on its own thread.
        unsafe {
            let inner = webview.webview();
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
            let received = core.clone();
            inner
                .add_WebMessageReceived(
                    &WebMessageReceivedEventHandler::create(Box::new(move |_, message| {
                        if let Some(message) = message {
                            // Fails for what is not text, which counts too.
                            let mut text = PWSTR::null();
                            let is_text = message.TryGetWebMessageAsString(&mut text).is_ok();
                            let text = is_text.then(|| take_pwstr(text));
                            let bytes = text.as_ref().map(String::len);
                            crate::receive(&received, bytes, || text.unwrap_or_default());
                        }
                        Ok(())
                    })),
                    &mut token,
                )
                .map_err(|error| failed(error.to_string()))?;
        }
        Ok(Self {
            webview,
            meter,
            _folder: folder,
        })
    }

    /// WebView2 has no content rules. Whether it looks up the name in a
    /// `<link rel=dns-prefetch>` past the proxy is not checked: no test sees a
    /// lookup on Windows.
    pub(crate) fn filter(&self, ready: impl Fn(bool) + 'static) {
        ready(true);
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

    pub(crate) fn end_process(&self) -> bool {
        self.meter.kill()
    }

    pub(crate) fn meter(&self) -> Meter {
        self.meter.clone()
    }

    pub(crate) fn refresh(&self) {}

    pub(crate) fn set_bounds(&self, bounds: Bounds) {
        let _ = self.webview.set_bounds(rect(bounds));
    }

    pub(crate) fn set_visible(&self, visible: bool) {
        let _ = self.webview.set_visible(visible);
    }
}

#[cfg(feature = "test-openings")]
impl View {
    pub(crate) fn end_call(&self) -> &'static str {
        "TerminateProcess"
    }

    fn tell_browser(&self, method: PCWSTR, what: &str) {
        let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|result, _| result));
        // SAFETY: a call on the view's own thread, with strings that outlive it.
        unsafe {
            let view = self.webview.webview();
            let _ = view.CallDevToolsProtocolMethod(method, &HSTRING::from(what), &done);
        }
    }

    pub(crate) fn click(&self, x: f64, y: f64) {
        for kind in ["mousePressed", "mouseReleased"] {
            let mouse = format!(
                r#"{{"type":"{kind}","x":{x},"y":{y},"button":"left","buttons":1,"clickCount":1}}"#
            );
            self.tell_browser(w!("Input.dispatchMouseEvent"), &mouse);
        }
    }

    pub(crate) fn copy_all(&self) {
        for (key, command) in [("a", "selectAll"), ("c", "copy")] {
            let key = format!(
                r#"{{"type":"keyDown","modifiers":2,"key":"{key}","commands":["{command}"]}}"#
            );
            self.tell_browser(w!("Input.dispatchKeyEvent"), &key);
        }
    }
}

/// Measures and ends one page's processes, from any thread.
#[derive(Clone)]
pub(crate) struct Meter(Arc<Browser>);

/// The page's own browser process. The handle is taken while the view that was
/// just built shows it to be the page's, and as long as it is held Windows gives
/// the number to no other process.
struct Browser {
    handle: HANDLE,
    pid: u32,
    /// Windows refuses to end a process that is on its way out, which is no
    /// failure once it has taken the order.
    told: AtomicBool,
}

// SAFETY: a process handle may be used and closed from any thread.
unsafe impl Send for Browser {}
// SAFETY: as above.
unsafe impl Sync for Browser {}

impl Drop for Browser {
    fn drop(&mut self) {
        // SAFETY: ours, and closed once.
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

impl Meter {
    fn new(webview: &WebView) -> windows::core::Result<Self> {
        let rights: PROCESS_ACCESS_RIGHTS =
            PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
        // SAFETY: calls on the view just built, on its own thread.
        unsafe {
            let mut pid = 0;
            webview.webview().BrowserProcessId(&mut pid)?;
            let handle = OpenProcess(rights, false, pid)?;
            Ok(Self(Arc::new(Browser {
                handle,
                pid,
                told: AtomicBool::new(false),
            })))
        }
    }

    #[cfg(feature = "test-openings")]
    pub(crate) fn pid(&self) -> Option<u32> {
        Some(self.0.pid)
    }

    /// What the browser process and those it started have committed.
    pub(crate) fn bytes(&self) -> Option<u64> {
        let mut pids = vec![self.0.pid];
        // SAFETY: plain calls, on a snapshot that is closed below and an entry
        // that says how large it is.
        unsafe {
            let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
            let mut entry = PROCESSENTRY32W {
                dwSize: size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut next = Process32FirstW(all, &mut entry);
            while next.is_ok() {
                if entry.th32ParentProcessID == self.0.pid {
                    pids.push(entry.th32ProcessID);
                }
                next = Process32NextW(all, &mut entry);
            }
            let _ = CloseHandle(all);
        }
        Some(pids.into_iter().filter_map(committed).sum())
    }

    /// Whether the process is over.
    pub(crate) fn kill(&self) -> bool {
        if self.0.told.load(Relaxed) {
            return true;
        }
        // SAFETY: calls on a handle that is held.
        let ended = unsafe {
            TerminateProcess(self.0.handle, 1).is_ok()
                || WaitForSingleObject(self.0.handle, 0) == WAIT_OBJECT_0
        };
        if ended {
            self.0.told.store(true, Relaxed);
        }
        ended
    }
}

fn committed(pid: u32) -> Option<u64> {
    let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: size,
        ..Default::default()
    };
    // SAFETY: a handle closed below, and counters of the size given.
    let read = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let counters = (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>();
        let read = K32GetProcessMemoryInfo(process, counters, size);
        let _ = CloseHandle(process);
        read
    };
    read.as_bool().then_some(counters.PrivateUsage as u64)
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
        let remove = move || {
            for _ in 0..20 {
                if std::fs::remove_dir_all(&folder).is_ok() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        };
        // Windows starts no thread in a process that is exiting; the folder then
        // stays with the system's other temporary files.
        let _ = std::thread::Builder::new().spawn(remove);
    }
}

fn rect(bounds: Bounds) -> Rect {
    Rect {
        position: LogicalPosition::new(bounds.x, bounds.y).into(),
        size: LogicalSize::new(bounds.width, bounds.height).into(),
    }
}
