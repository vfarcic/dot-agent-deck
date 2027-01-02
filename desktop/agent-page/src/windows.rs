//! WebView2. Each page has a data folder of its own, and so a browser process of
//! its own: that is what ending a page ends.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED, ICoreWebView2Controller,
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, ExecuteScriptCompletedHandler, FocusChangedEventHandler,
    ProcessFailedEventHandler, WebMessageReceivedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE, STILL_ACTIVE, WAIT_OBJECT_0, WIN32_ERROR};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VIRTUAL_KEY, VK_0, VK_ADD, VK_CONTROL, VK_F6, VK_MENU, VK_N, VK_NUMPAD0,
    VK_OEM_MINUS, VK_OEM_PLUS, VK_SHIFT, VK_SUBTRACT,
};
use windows::core::{HSTRING, PWSTR};
use wry::raw_window_handle::HasWindowHandle;
use wry::{
    Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows,
    dpi::{LogicalPosition, LogicalSize},
};
#[cfg(feature = "test-openings")]
use {
    webview2_com::CallDevToolsProtocolMethodCompletedHandler,
    windows::core::{PCWSTR, w},
};

use crate::keys::Pressed;
use crate::limits::Said;
use crate::protections::Boundary;
use crate::shares::{Read, Share, share, total};
use crate::{Bounds, Core, End, Live, OpenError, Page, PageId};

/// The window a page is laid over.
pub type Host<'a> = &'a dyn HasWindowHandle;

/// Calls `ended` when the app's own document went with its process, which the app
/// is not told of otherwise. Its pages are over it still.
pub fn watch_app(app: &ICoreWebView2Controller, ended: impl Fn() + 'static) {
    let failed = ProcessFailedEventHandler::create(Box::new(move |_, event| {
        // Only these two are taken for the end of the document.
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
        if let Some(event) = event {
            // SAFETY: a getter of the event the handler is given.
            unsafe { event.ProcessFailedKind(&mut kind)? };
        }
        if [
            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
        ]
        .contains(&kind)
        {
            ended();
        }
        Ok(())
    }));
    let mut token = 0;
    // SAFETY: calls on a live view of the app's, on its own thread.
    unsafe {
        if let Ok(view) = app.CoreWebView2() {
            let _ = view.add_ProcessFailed(&failed, &mut token);
        }
    }
}

pub(crate) fn load(page: &Live) {
    crate::begin(page);
}

/// What this system needs beside `guard.js`.
pub(crate) const GUARD: &str = "";

pub(crate) struct View {
    /// Dropped before the folder, which the browser holds open.
    webview: WebView,
    meter: Meter,
    has_keyboard: Rc<Cell<bool>>,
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
            // The policy has nothing against WebRTC, and Chromium's switch
            // `--force-webrtc-ip-handling-policy` did not stop WebView2 (runtime of
            // 2026-12-27). So a script takes it away, in every frame.
            base = base.with_initialization_script_for_main_only(NO_WEBRTC, false);
        }
        let webview = crate::shape(base, core, page)
            .with_https_scheme(true)
            .with_additional_browser_args(arguments)
            // As in the app's own window: no reload, print or find by a key. The app's
            // keys still come to `watch_keys`, and copy and paste to the page.
            .with_browser_accelerator_keys(false)
            .with_bounds(rect(page.bounds))
            .with_visible(false)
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
                            let said = text
                                .as_ref()
                                .map_or(Said::Other, |text| Said::Text(text.len()));
                            crate::receive(&received, said, || text.unwrap_or_default());
                        }
                        Ok(())
                    })),
                    &mut token,
                )
                .map_err(|error| failed(error.to_string()))?;
        }
        let has_keyboard = watch_keys(id, &webview).map_err(|error| failed(error.to_string()))?;
        Ok(Self {
            webview,
            meter,
            has_keyboard,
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

    /// Runs a script of the deck's, and calls `answered` once it has run.
    pub(crate) fn run(&self, script: &str, answered: impl Fn() + 'static) {
        let done = ExecuteScriptCompletedHandler::create(Box::new(move |_, _| {
            answered();
            Ok(())
        }));
        // SAFETY: a call on the view's own thread, with a string that outlives it.
        unsafe {
            let _ = self
                .webview
                .webview()
                .ExecuteScript(&HSTRING::from(script), &done);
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

    pub(crate) fn set_zoom(&self, factor: f64) {
        let _ = self.webview.zoom(factor);
    }

    pub(crate) fn focus(&self) {
        let _ = self.webview.focus();
    }

    pub(crate) fn has_keyboard(&self) -> bool {
        self.has_keyboard.get()
    }
}

/// Takes the app's keys while the page has the keyboard, which WebView2 offers to
/// the app ahead of the page. Answers whether the page has it.
fn watch_keys(id: PageId, webview: &WebView) -> windows::core::Result<Rc<Cell<bool>>> {
    let has_keyboard = Rc::new(Cell::new(false));
    let mut token = 0;
    // SAFETY: calls on the view just built, on its own thread, and in the handler
    // on the event it is given.
    unsafe {
        let controller = webview.controller();
        for (gets, is) in [(true, true), (false, false)] {
            let has_keyboard = has_keyboard.clone();
            let handler = FocusChangedEventHandler::create(Box::new(move |_, _| {
                has_keyboard.set(is);
                Ok(())
            }));
            if gets {
                controller.add_GotFocus(&handler, &mut token)?;
            } else {
                controller.add_LostFocus(&handler, &mut token)?;
            }
        }
        let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, event| {
            let Some(event) = event else { return Ok(()) };
            let (mut kind, mut key) = (COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, 0);
            event.KeyEventKind(&mut kind)?;
            event.VirtualKey(&mut key)?;
            let key = VIRTUAL_KEY(key as u16);
            let character = match key {
                VK_OEM_PLUS | VK_ADD => Some('+'),
                VK_OEM_MINUS | VK_SUBTRACT => Some('-'),
                VK_0 | VK_NUMPAD0 => Some('0'),
                VK_N => Some('n'),
                VK_F6 => None,
                _ => return Ok(()),
            };
            let held = |key: VIRTUAL_KEY| GetKeyState(key.0.into()) < 0;
            let pressed = Pressed {
                character,
                command: held(VK_CONTROL),
                alt: held(VK_MENU),
                shift: held(VK_SHIFT),
            };
            if kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && crate::pressed(id, pressed) {
                event.SetHandled(true)?;
            }
            Ok(())
        }));
        controller.add_AcceleratorKeyPressed(&handler, &mut token)?;
    }
    Ok(has_keyboard)
}

#[cfg(feature = "test-openings")]
impl View {
    pub(crate) fn end_call(&self) -> &'static str {
        "TerminateProcess"
    }

    pub(crate) fn is_visible(&self) -> bool {
        let mut visible = Default::default();
        // SAFETY: a getter, on the view's own thread.
        let asked = unsafe { self.webview.controller().IsVisible(&mut visible) };
        asked.is_ok() && visible.as_bool()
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

    /// Not done: what the engine is sent this way does not come past the app, and
    /// what the system is sent goes to whichever window is in front.
    pub(crate) fn press(&self, _: crate::probe::Key) {}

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

    /// What the browser process and its direct children have committed, or `None`
    /// when one that is listed may run and cannot be read. Not in it are a process
    /// that starts after the list was taken, one further down, and those missing
    /// where `Process32NextW` fails midway.
    pub(crate) fn bytes(&self) -> Option<u64> {
        let mut children = Vec::new();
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
                    children.push(entry.th32ProcessID);
                }
                next = Process32NextW(all, &mut entry);
            }
            let _ = CloseHandle(all);
        }
        // A child can end between the snapshot and this.
        total(committed(self.0.pid), children.into_iter().map(committed))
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

    /// Whether the page has no browser process any more.
    pub(crate) fn gone(&self) -> bool {
        // SAFETY: a call on a handle that is held.
        unsafe { WaitForSingleObject(self.0.handle, 0) == WAIT_OBJECT_0 }
    }
}

fn committed(pid: u32) -> Share {
    // SAFETY: a plain call. `read` closes the handle.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) };
    share(match process {
        Ok(process) => Ok(read(process)),
        Err(why) => Err(WIN32_ERROR::from_error(&why).map(|code| code.0)),
    })
}

/// Reads a process and closes its handle. Whether it ended is asked for with its
/// exit code, as that takes no right the memory does not take too.
fn read(process: HANDLE) -> Read {
    let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: size,
        ..Default::default()
    };
    let mut code = 0;
    // SAFETY: calls on a handle that is ours and closed last, with counters of the
    // size given.
    unsafe {
        let into = (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>();
        let read = K32GetProcessMemoryInfo(process, into, size).as_bool();
        let told = GetExitCodeProcess(process, &mut code).is_ok();
        let _ = CloseHandle(process);
        Read {
            bytes: read.then_some(counters.PrivateUsage as u64),
            ended: told && code != STILL_ACTIVE.0 as u32,
        }
    }
}

/// The browser's data folder, removed after the page where Windows allows that in
/// time.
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
        // A process that is exiting may not get a thread; the folder then stays with
        // the system's other temporary files.
        let _ = std::thread::Builder::new().spawn(remove);
    }
}

fn rect(bounds: Bounds) -> Rect {
    Rect {
        position: LogicalPosition::new(bounds.x, bounds.y).into(),
        size: LogicalSize::new(bounds.width, bounds.height).into(),
    }
}

#[cfg(test)]
mod tests {
    use std::process::{Child, Command, Stdio};

    use super::*;

    /// Runs until its input is closed or it is killed.
    fn child() -> Child {
        let mut command = Command::new("cmd");
        command.stdin(Stdio::piped()).stdout(Stdio::null());
        command.spawn().expect("cmd starts")
    }

    fn end(child: &mut Child) {
        child.kill().expect("a child of ours can be ended");
        child.wait().expect("its status");
    }

    #[test]
    fn a_process_that_ended_counts_as_nothing() {
        let mut child = child();
        assert!(matches!(committed(child.id()), Share::Bytes(1..)));
        end(&mut child);
        // `child` holds a handle, so the number is still that process's.
        assert_eq!(committed(child.id()), Share::Ended);
    }

    #[test]
    fn a_number_without_a_process_counts_as_nothing() {
        // Far past any number Windows gives, and a multiple of four as those are.
        assert_eq!(committed(u32::MAX - 3), Share::Ended);
    }

    #[test]
    fn a_running_process_that_cannot_be_read_is_not_nothing() {
        // SAFETY: a plain call; `read` closes the handle. It lacks the right to read.
        let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, std::process::id()) };
        let read = read(process.expect("a handle on this process"));
        assert_eq!(share(Ok(read)), Share::Unread);
    }

    #[test]
    fn a_child_that_ends_does_not_fail_the_measurement() {
        let pid = std::process::id();
        // SAFETY: a plain call; the browser closes the handle.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) };
        let this = Meter(Arc::new(Browser {
            handle: handle.expect("a handle on this process"),
            pid,
            told: AtomicBool::new(false),
        }));
        let mut child = child();
        assert!(this.bytes().is_some());
        end(&mut child);
        assert!(this.bytes().is_some());
    }
}
