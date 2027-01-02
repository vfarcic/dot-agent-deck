//! Where the runner puts its tests: in lanes, each of which runs one at a time.

use std::fs::{self, File};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

/// Well past the slowest, which waits out a page that is never ended.
const LIMIT: Duration = Duration::from_secs(120);

/// How many lanes there are, in place of the number the machine's processors give.
/// Read on Linux only.
const ASKED: &str = "DAD_PAGE_ENGINE_LANES";

/// Half the processors, as a page and what draws it can keep two busy. One where
/// tests cannot be kept apart: on macOS and Windows they share the clipboard, the
/// keyboard and the screen, where a window covers another.
pub fn count() -> usize {
    if !cfg!(target_os = "linux") {
        return 1;
    }
    if let Ok(asked) = std::env::var(ASKED) {
        let asked = asked.parse::<usize>().ok().filter(|lanes| *lanes > 0);
        return asked.unwrap_or_else(|| panic!("{ASKED} is not a number of lanes"));
    }
    let processors = std::thread::available_parallelism().map_or(1, usize::from);
    (processors / 2).clamp(1, 4)
}

pub struct Lane {
    /// What its tests print, and on Linux their cache folder: the deck compiles its
    /// content rules into a file there, and fails while another process does.
    folder: PathBuf,
    #[cfg(target_os = "linux")]
    screen: Screen,
}

impl Lane {
    pub fn new(number: usize) -> Self {
        let name = format!("dad-page-engine-lane-{}-{number}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        fs::create_dir_all(&folder).expect("a folder for a lane");
        Self {
            folder,
            #[cfg(target_os = "linux")]
            screen: Screen::start(),
        }
    }

    /// Runs one test in a process of its own, and ends that when it takes too long.
    /// How it went, and what it printed.
    pub fn run(&self, name: &str) -> (&'static str, String) {
        // A file and not a pipe: a page's process that outlives its test would keep
        // a pipe open, and reading it to the end would wait for that process.
        let path = self.folder.join(name.replace("::", "-") + ".log");
        let output = File::create(&path).expect("a file for what a test prints");
        let errors = output.try_clone().expect("the same file");
        let mut command = Command::new(std::env::current_exe().expect("this program"));
        command
            .args([name, "--exact", "--include-ignored"])
            .stdout(output)
            .stderr(errors);
        #[cfg(target_os = "linux")]
        command
            .env("DISPLAY", &self.screen.display)
            .env("GDK_BACKEND", "x11")
            .env_remove("WAYLAND_DISPLAY")
            .env("XDG_CACHE_HOME", self.folder.join("cache"));
        let mut child = command.spawn().expect("this program runs");
        let until = Instant::now() + LIMIT;
        let verdict = loop {
            match child.try_wait().expect("its status") {
                Some(status) if status.success() => break "ok",
                Some(_) => break "FAILED",
                None if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
                None => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break "TIMED OUT";
                }
            }
        };
        let printed = fs::read(&path).expect("what the test printed");
        let mut printed = String::from_utf8_lossy(&printed).into_owned();
        if !printed.is_empty() && !printed.ends_with('\n') {
            printed.push('\n');
        }
        (verdict, printed)
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// An X server, and with it a clipboard, a selection and a keyboard.
#[cfg(target_os = "linux")]
struct Screen {
    server: std::process::Child,
    display: String,
}

#[cfg(target_os = "linux")]
impl Screen {
    /// The server takes a free display by itself and says which once it is ready.
    /// `-noreset`, as it otherwise starts over whenever its last window closes,
    /// which is between any two tests.
    fn start() -> Self {
        use std::io::{BufRead, BufReader};
        use std::process::Stdio;
        let mut server = Command::new("Xvfb")
            .args(["-displayfd", "1", "-screen", "0", "1280x1024x24"])
            .args(["-noreset", "-nolisten", "tcp"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("Xvfb, which the tests are run on, starts");
        let mut number = String::new();
        let says = server.stdout.take().expect("its output");
        let read = BufReader::new(says).read_line(&mut number);
        read.expect("the number of its display");
        let number = number.trim();
        assert!(!number.is_empty(), "Xvfb ended before it had a display");
        Self {
            server,
            display: format!(":{number}"),
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for Screen {
    fn drop(&mut self) {
        // Asked to end and not killed, so that it removes its lock file and socket.
        // SAFETY: a plain call, for a child that was not collected yet.
        unsafe { libc::kill(self.server.id() as i32, libc::SIGTERM) };
        let _ = self.server.wait();
    }
}
