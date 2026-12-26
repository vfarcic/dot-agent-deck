//! A window with the app's stand-in in it, and pages opened over that.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use agent_page::{Boundary, Bounds, Event, MainThread, Page, PageId};

use window::Window;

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
        let ready = stage.wait(Duration::from_secs(20), |stage| {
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
                libraries: Arc::new(|_| None),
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

    pub fn open(&self, off: &[Boundary], html: &str) -> PageId {
        self.try_open(off, html).expect("the page opens")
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

/// The process a page opened by `open` runs in.
pub fn open_and_find_process(
    stage: &mut Stage,
    open: impl FnOnce(&Stage) -> PageId,
) -> (PageId, u32) {
    let before = processes::web();
    let id = open(stage);
    let found = Cell::new(None);
    stage.wait(Duration::from_secs(20), |_| {
        found.set(processes::of_page(id, &before));
        found.get().is_some()
    });
    (id, found.get().expect("the page's process"))
}

#[cfg(target_os = "linux")]
mod window {
    //! Plain GTK: tao's loop blocks when it is entered a second time.
    use gtk::prelude::*;
    use wry::{WebView, WebViewBuilder, WebViewBuilderExtUnix, WebViewExtUnix};

    pub struct Window {
        _window: gtk::Window,
        overlay: gtk::Overlay,
    }

    impl Window {
        pub fn over(app: WebViewBuilder) -> (Self, WebView) {
            gtk::init().expect("a display: run this under `xvfb-run -a`");
            let window = gtk::Window::new(gtk::WindowType::Toplevel);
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

#[cfg(target_os = "linux")]
pub mod processes {
    //! WebKitGTK does not say which process is a view's, but it is a child of
    //! ours that was not there before.
    use agent_page::PageId;

    fn stat(pid: u32) -> Option<(String, u32)> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let name = stat[stat.find('(')? + 1..stat.rfind(')')?].to_string();
        let mut rest = stat[stat.rfind(')')? + 1..].split_whitespace();
        let state = rest.next()?;
        let parent = rest.next()?.parse().ok()?;
        (state != "Z").then_some((name, parent))
    }

    fn is_ours(mut pid: u32) -> bool {
        while let Some((_, parent)) = stat(pid) {
            if parent == std::process::id() {
                return true;
            }
            pid = parent;
        }
        false
    }

    pub fn web() -> Vec<u32> {
        let processes = std::fs::read_dir("/proc").unwrap().flatten();
        let pids = processes.filter_map(|entry| entry.file_name().to_str()?.parse().ok());
        // The kernel keeps fifteen bytes of a name.
        pids.filter(|pid| stat(*pid).is_some_and(|(name, _)| name.contains("WebKitWebPr")))
            .filter(|pid| is_ours(*pid))
            .collect()
    }

    pub fn of_page(_: PageId, before: &[u32]) -> Option<u32> {
        web().into_iter().find(|pid| !before.contains(pid))
    }

    pub fn alive(pid: u32) -> bool {
        stat(pid).is_some()
    }
}

#[cfg(target_os = "macos")]
pub mod processes {
    use agent_page::PageId;

    /// The engine names a page's process itself, so none need ruling out.
    pub fn web() -> Vec<u32> {
        Vec::new()
    }

    pub fn of_page(id: PageId, _: &[u32]) -> Option<u32> {
        agent_page::process_id(id)
    }

    pub fn alive(pid: u32) -> bool {
        // SAFETY: signal 0 sends nothing; it asks whether the process is there.
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }
}

#[cfg(windows)]
pub mod processes {
    use agent_page::PageId;

    pub fn web() -> Vec<u32> {
        Vec::new()
    }

    /// The page's browser process; its renderer is a child of it.
    pub fn of_page(id: PageId, _: &[u32]) -> Option<u32> {
        agent_page::process_id(id)
    }

    /// Whether the browser process or a child of it runs.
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
}
