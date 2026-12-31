//! A window with the app's stand-in in it, and pages opened over that.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use agent_page::{Boundary, Bounds, End, Event, MainThread, Page, PageId, probe};

use window::Window;

use crate::page_libraries::{PAGE_LIBRARIES, PageLibrary};

/// What the app serves, out of the npm packages its build embeds it from.
fn library(name: &str) -> Option<Cow<'static, [u8]>> {
    let mut all = PAGE_LIBRARIES.iter();
    let library = all.find(|library| library.file == name)?;
    std::fs::read(installed(library)).ok().map(Cow::Owned)
}

pub fn installed(library: &PageLibrary) -> PathBuf {
    let packages = Path::new(env!("CARGO_MANIFEST_DIR")).join("../node_modules");
    packages.join(library.package).join(library.dist)
}

type Job = Box<dyn FnOnce() + Send>;

pub struct Stage {
    window: Window,
    /// Stands for the app's own webview, in the same window as the pages.
    app: wry::WebView,
    jobs: mpsc::Receiver<Job>,
    main: MainThread,
    log: Rc<RefCell<Vec<(PageId, Event)>>>,
    /// The longest the main thread was away from its events.
    pub longest_stall: Duration,
}

impl Stage {
    pub fn new() -> Self {
        let app = wry::WebViewBuilder::new()
            .with_incognito(true)
            .with_html("<title>app</title><p>The app");
        let (window, app) = Window::over(app);
        let (send, jobs) = mpsc::channel::<Job>();
        let send = Mutex::new(send);
        let main: MainThread = Arc::new(move |job| {
            let _ = send.lock().unwrap().send(job);
        });
        let mut stage = Self {
            window,
            app,
            jobs,
            main,
            log: Rc::default(),
            longest_stall: Duration::ZERO,
        };
        // Long, as this is about the machine: once, on macOS 15 in CI, it took more
        // than 20 seconds for two tests on end.
        let ready = stage.wait(Duration::from_secs(60), |stage| {
            stage.app_answers_within(Duration::from_secs(1))
        });
        assert!(ready, "the app's own view never answered");
        stage.longest_stall = Duration::ZERO;
        stage
    }

    pub fn try_open(&self, off: &[Boundary], html: &str) -> Result<PageId, agent_page::OpenError> {
        let log = self.log.clone();
        agent_page::open_without(
            off,
            self.window.host(),
            Page {
                html: html.into(),
                libraries: Arc::new(library),
                bounds: Bounds {
                    x: 100.0,
                    y: 100.0,
                    width: 600.0,
                    height: 400.0,
                },
            },
            self.main.clone(),
            move |id, event| log.borrow_mut().push((id, event)),
        )
    }

    /// Opens a page and shows it, as the app does: once a page that was closed just
    /// now has made room, and nothing is in its way.
    pub fn open(&mut self, off: &[Boundary], html: &str) -> PageId {
        let mut opened = self.try_open(off, html);
        self.wait(Duration::from_secs(4), |stage| {
            if !matches!(opened, Err(agent_page::OpenError::TooMany)) {
                return true;
            }
            let there_were = agent_page::ending();
            opened = stage.try_open(off, html);
            there_were == 0
        });
        let id = opened.expect("the page opens");
        agent_page::set_visible(id, true);
        id
    }

    #[cfg(target_os = "linux")]
    pub fn menus(&self) -> usize {
        self.window.menus()
    }

    /// Lets the window system, the web engine and the deck's jobs run.
    pub fn run_for(&mut self, time: Duration) {
        let until = Instant::now() + time;
        while Instant::now() < until {
            let step = Instant::now();
            self.window.run_events();
            while let Ok(job) = self.jobs.try_recv() {
                job();
            }
            self.longest_stall = self.longest_stall.max(step.elapsed());
        }
    }

    /// Runs until `done`, or until `limit` has passed. Whether it was done.
    pub fn wait(&mut self, limit: Duration, mut done: impl FnMut(&mut Self) -> bool) -> bool {
        let until = Instant::now() + limit;
        loop {
            if done(self) {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            self.run_for(Duration::from_millis(20));
        }
    }

    pub fn app_answers_within(&mut self, limit: Duration) -> bool {
        let answered = Arc::new(Mutex::new(false));
        let answer = answered.clone();
        let _ = self
            .app
            .evaluate_script_with_callback("1", move |_| *answer.lock().unwrap() = true);
        self.wait(limit, |_| *answered.lock().unwrap())
    }

    pub fn events(&self, id: PageId) -> Vec<Event> {
        let log = self.log.borrow();
        let of = log.iter().filter(|(page, _)| *page == id);
        of.map(|(_, event)| event.clone()).collect()
    }

    pub fn messages(&self, id: PageId) -> Vec<String> {
        let texts = self.events(id).into_iter().filter_map(|event| match event {
            Event::Message(text) => Some(text),
            _ => None,
        });
        texts.collect()
    }

    /// The process an opened page runs in, once it has started.
    pub fn process_of(&mut self, id: PageId) -> u32 {
        let found = Cell::new(None);
        self.wait(Duration::from_secs(20), |_| {
            found.set(probe::process_id(id));
            found.get().is_some()
        });
        found.get().expect("the page's process")
    }

    /// Whether a page ended for that reason, within that time.
    pub fn ended_within(&mut self, limit: Duration, id: PageId, why: End) -> bool {
        let ended = Event::Ended(why);
        self.wait(limit, |stage| stage.events(id).contains(&ended))
    }

    /// The first message of a page that sends one.
    pub fn first_message(&mut self, id: PageId) -> String {
        let came = self.wait(Duration::from_secs(20), |stage| {
            !stage.messages(id).is_empty()
        });
        assert!(
            came,
            "the page sent nothing; its events: {:?}",
            self.events(id)
        );
        self.messages(id).remove(0)
    }
}

#[cfg(target_os = "linux")]
mod window {
    //! Plain GTK: tao's loop blocks when it is entered a second time.
    use gtk::prelude::*;
    use wry::{WebView, WebViewBuilder, WebViewBuilderExtUnix, WebViewExtUnix};

    pub struct Window {
        _window: gtk::ApplicationWindow,
        overlay: gtk::Overlay,
    }

    impl Window {
        pub fn over(app: WebViewBuilder) -> (Self, WebView) {
            gtk::init().expect("a display: run this under `xvfb-run -a`");
            // With an application, which Wry wants of a page's new window.
            let alone = gtk::gio::ApplicationFlags::NON_UNIQUE;
            let application = gtk::Application::new(None, alone);
            let nothing: Option<&gtk::gio::Cancellable> = None;
            application.register(nothing).expect("an application");
            let window = gtk::ApplicationWindow::new(&application);
            window.set_default_size(900, 600);
            let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
            window.add(&content);
            let app = app.build_gtk(&content).expect("the app's view");
            let overlay = agent_page::overlay_over(&app.webview()).expect("an overlay");
            window.show_all();
            let _window = window;
            (Self { _window, overlay }, app)
        }

        pub fn host(&self) -> agent_page::Host<'_> {
            &self.overlay
        }

        /// How many menus are open. Each is a window of its own.
        pub fn menus(&self) -> usize {
            let all = gtk::Window::list_toplevels().into_iter();
            let windows = all.filter_map(|window| window.downcast::<gtk::Window>().ok());
            windows
                .filter(|window| window.is_visible())
                .filter(|window| window.window_type() == gtk::WindowType::Popup)
                .count()
        }

        pub fn run_events(&mut self) {
            while gtk::events_pending() {
                gtk::main_iteration_do(false);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod window {
    use std::time::{Duration, Instant};

    use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder};
    use tao::platform::run_return::EventLoopExtRunReturn;
    use wry::{WebView, WebViewBuilder};

    pub struct Window {
        events: EventLoop<()>,
        window: tao::window::Window,
    }

    impl Window {
        pub fn over(app: WebViewBuilder) -> (Self, WebView) {
            let events: EventLoop<()> = EventLoopBuilder::new().build();
            let window = tao::window::WindowBuilder::new()
                .with_title("agent-page engine test")
                .with_inner_size(tao::dpi::LogicalSize::new(900.0, 600.0))
                .build(&events)
                .expect("a window");
            let app = app.build_as_child(&window).expect("the app's view");
            (Self { events, window }, app)
        }

        pub fn host(&self) -> agent_page::Host<'_> {
            &self.window
        }

        pub fn run_events(&mut self) {
            let deadline = Instant::now() + Duration::from_millis(10);
            self.events.run_return(|_, _, flow| {
                *flow = if Instant::now() >= deadline {
                    ControlFlow::Exit
                } else {
                    ControlFlow::WaitUntil(deadline)
                };
            });
        }
    }
}

/// The system clipboard, read and written past the engine. Running these tests on
/// your own desktop replaces what you had on it.
pub mod clipboard {
    /// Which clipboard: the one the copy key fills, or on Linux the one that
    /// holds what is selected and a middle click pastes.
    #[derive(Clone, Copy)]
    pub enum Which {
        Copied,
        #[cfg(target_os = "linux")]
        Selected,
    }

    #[cfg(target_os = "linux")]
    fn of(which: Which) -> gtk::Clipboard {
        gtk::Clipboard::get(match which {
            Which::Copied => &gtk::gdk::SELECTION_CLIPBOARD,
            Which::Selected => &gtk::gdk::SELECTION_PRIMARY,
        })
    }

    #[cfg(target_os = "linux")]
    pub fn set(which: Which, text: &str) {
        of(which).set_text(text);
    }

    #[cfg(target_os = "linux")]
    pub fn get(which: Which) -> String {
        of(which).wait_for_text().unwrap_or_default().into()
    }

    #[cfg(not(target_os = "linux"))]
    fn run(program: &str, arguments: &[&str], input: &str) -> String {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut child = Command::new(program)
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the system's own clipboard command");
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    #[cfg(target_os = "macos")]
    pub fn set(_: Which, text: &str) {
        run("pbcopy", &[], text);
    }

    #[cfg(target_os = "macos")]
    pub fn get(_: Which) -> String {
        run("pbpaste", &[], "")
    }

    #[cfg(windows)]
    pub fn set(_: Which, text: &str) {
        let command = "$input | Set-Clipboard";
        run("powershell", &["-NoProfile", "-Command", command], text);
    }

    #[cfg(windows)]
    pub fn get(_: Which) -> String {
        run(
            "powershell",
            &["-NoProfile", "-Command", "Get-Clipboard -Raw"],
            "",
        )
    }
}

pub mod processes {
    #[cfg(target_os = "linux")]
    pub fn alive(pid: u32) -> bool {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        // One that ended is `Z` until this process collects it.
        let state = stat
            .rfind(')')
            .and_then(|end| stat[end + 1..].trim().chars().next());
        state.is_some_and(|state| state != 'Z')
    }

    #[cfg(target_os = "macos")]
    pub fn alive(pid: u32) -> bool {
        // SAFETY: signal 0 sends nothing; it asks whether the process is there.
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }

    /// Whether the page's browser process or a child of it runs.
    #[cfg(windows)]
    pub fn alive(pid: u32) -> bool {
        let script = format!(
            "@(Get-CimInstance Win32_Process | \
             Where-Object {{ $_.ProcessId -eq {pid} -or $_.ParentProcessId -eq {pid} }}).Count"
        );
        let output = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .output()
            .expect("powershell");
        String::from_utf8_lossy(&output.stdout).trim() != "0"
    }

    #[cfg(unix)]
    pub fn kill(pid: u32) {
        // SAFETY: a plain call, for a page's process.
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    }

    /// The most memory this process, the app's stand-in, ever had, in MiB, or why
    /// that could not be read.
    #[cfg(target_os = "linux")]
    pub fn peak_of_this() -> Result<u64, String> {
        let status = std::fs::read_to_string("/proc/self/status").map_err(|e| e.to_string())?;
        let kilobytes = status
            .lines()
            .find_map(|line| line.strip_prefix("VmHWM:"))
            .and_then(|line| line.split_whitespace().next()?.parse::<u64>().ok());
        kilobytes
            .map(|kilobytes| kilobytes / 1024)
            .ok_or_else(|| format!("no VmHWM in {status:?}"))
    }

    #[cfg(target_os = "macos")]
    pub fn peak_of_this() -> Result<u64, String> {
        // SAFETY: a struct of numbers, of the kind asked for.
        unsafe {
            let mut usage: libc::rusage_info_v4 = std::mem::zeroed();
            let this = std::process::id() as i32;
            let read = libc::proc_pid_rusage(this, libc::RUSAGE_INFO_V4, (&raw mut usage).cast());
            if read != 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            Ok(usage.ri_lifetime_max_phys_footprint / (1024 * 1024))
        }
    }

    #[cfg(windows)]
    pub fn peak_of_this() -> Result<u64, String> {
        let command = format!(
            "(Get-Process -Id {}).PeakPagedMemorySize64",
            std::process::id()
        );
        let output = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &command])
            .output()
            .map_err(|e| e.to_string())?;
        let bytes: u64 = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .map_err(|e| format!("{e}: {output:?}"))?;
        Ok(bytes / (1024 * 1024))
    }
}
