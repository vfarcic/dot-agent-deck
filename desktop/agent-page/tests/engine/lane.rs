//! Where the runner puts its tests: in lanes, each of which runs one at a time.

use std::fs::{self, File};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use tempfile::TempDir;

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
    /// Before the folder, so that it ends before its key is removed.
    #[cfg(target_os = "linux")]
    screen: Screen,
    /// What its tests print, and on Linux their cache folder: the deck compiles its
    /// content rules into a file there, and fails while another process does.
    /// Also the key to its screen. Made new, and on Unix for this user alone.
    folder: TempDir,
}

/// How a test went.
pub struct Ran {
    pub verdict: &'static str,
    pub printed: String,
    /// What it started could not be stopped, so nothing may run in this lane again.
    pub stuck: bool,
}

impl Lane {
    pub fn new() -> Self {
        let mut folder = tempfile::Builder::new();
        folder.prefix("dad-page-engine-lane-");
        // By itself it only follows the umask, which lets others read.
        #[cfg(unix)]
        folder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
        let folder = folder.tempdir().expect("a folder for a lane");
        Self {
            #[cfg(target_os = "linux")]
            screen: Screen::start(folder.path()),
            folder,
        }
    }

    /// Runs one test in a process of its own, and ends that when it takes too long.
    /// On Linux it returns once nothing that the test started runs any more.
    pub fn run(&self, name: &str) -> Ran {
        // A file and not a pipe: a page's process that outlives its test would keep
        // a pipe open, and reading it to the end would wait for that process.
        let path = self.folder.path().join(name.replace("::", "-") + ".log");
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
            .env("XAUTHORITY", &self.screen.key)
            .env("GDK_BACKEND", "x11")
            .env_remove("WAYLAND_DISPLAY")
            .env("XDG_CACHE_HOME", self.folder.path().join("cache"));
        #[cfg(target_os = "linux")]
        group::of_its_own(&mut command);
        let child = command.spawn().expect("this program runs");
        let (verdict, left) = finish(child);
        let printed = fs::read(&path).expect("what the test printed");
        let mut printed = String::from_utf8_lossy(&printed).into_owned();
        if !printed.is_empty() && !printed.ends_with('\n') {
            printed.push('\n');
        }
        let stuck = !left.is_empty();
        if stuck {
            printed += &format!("could not be stopped after {STOP:?}: {}\n", left.join(", "));
        }
        Ran {
            verdict: if stuck { "FAILED" } else { verdict },
            printed,
            stuck,
        }
    }
}

/// How long what is told to end may take to be gone.
const STOP: Duration = Duration::from_secs(10);

/// Waits for a test. A page's process can outlive it, for ten seconds and more, and
/// would then run beside the next one, so that is ended too. How the test went, and
/// what still runs after all.
#[cfg(target_os = "linux")]
fn finish(mut child: Child) -> (&'static str, Vec<String>) {
    let number = child.id();
    let until = Instant::now() + LIMIT;
    while !group::leader_ended(number) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    let in_time = group::leader_ended(number);
    // The test is not collected before its group is empty, so nobody else can have
    // been given the group's number.
    let until = Instant::now() + STOP;
    loop {
        group::kill(number);
        let left = group::running(number);
        if left.is_empty() {
            break;
        }
        if Instant::now() > until {
            return ("FAILED", left);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let status = child.wait().expect("its status");
    let verdict = match (in_time, status.success()) {
        (false, _) => "TIMED OUT",
        (true, true) => "ok",
        (true, false) => "FAILED",
    };
    (verdict, Vec::new())
}

/// Waits for a test. There is one lane here, and the system starts a page's process
/// itself, so what may outlive the test is not looked for.
#[cfg(not(target_os = "linux"))]
fn finish(mut child: Child) -> (&'static str, Vec<String>) {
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
    (verdict, Vec::new())
}

/// The process group of one test: itself and, as WebKit starts its processes
/// without leaving the group, those of its pages.
#[cfg(target_os = "linux")]
mod group {
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    /// Ended with this program too, as a Ctrl-C does not reach another group.
    pub fn of_its_own(command: &mut Command) {
        command.process_group(0);
        // SAFETY: one system call, which is allowed between a fork and an exec.
        unsafe {
            command.pre_exec(
                || match libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) {
                    0 => Ok(()),
                    _ => Err(std::io::Error::last_os_error()),
                },
            );
        }
    }

    /// Whether the test ended. It is left uncollected.
    pub fn leader_ended(number: u32) -> bool {
        // SAFETY: a plain structure of numbers, which the call below fills.
        let mut told: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let asked = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        // SAFETY: a child of ours that was not collected yet, and our own structure.
        let done = unsafe { libc::waitid(libc::P_PID, number, &mut told, asked) };
        assert_eq!(done, 0, "{}", std::io::Error::last_os_error());
        // SAFETY: the call succeeded; the number stays 0 while the child runs.
        unsafe { told.si_pid() != 0 }
    }

    pub fn kill(number: u32) {
        // SAFETY: a plain call, for a group whose first process was not collected.
        unsafe { libc::kill(-(number as i32), libc::SIGKILL) };
    }

    /// What runs in the group. One that ended and waits to be collected does not.
    pub fn running(number: u32) -> Vec<String> {
        let processes = std::fs::read_dir("/proc").expect("the list of processes");
        let stats = processes
            .filter_map(|process| std::fs::read_to_string(process.ok()?.path().join("stat")).ok());
        let ours = stats.filter(|stat| {
            // After the name, which can hold anything: state, parent, group.
            let after = stat.rfind(')').map_or("", |end| &stat[end + 1..]);
            let mut fields = after.split_whitespace();
            let state = fields.next();
            !matches!(state, None | Some("Z" | "X"))
                && fields.nth(1).and_then(|group| group.parse().ok()) == Some(number)
        });
        ours.map(|stat| stat[..=stat.rfind(')').unwrap_or(0)].to_string())
            .collect()
    }
}

/// An X server, and with it a clipboard, a selection and a keyboard.
#[cfg(target_os = "linux")]
struct Screen {
    server: Child,
    display: String,
    /// What a program needs to be let in, as `xvfb-run` makes it: without one the
    /// server takes every program of this machine, other users' too.
    key: std::path::PathBuf,
}

#[cfg(target_os = "linux")]
impl Screen {
    /// The server takes a free display by itself and says which once it is ready.
    /// `-noreset`, as it otherwise starts over whenever its last window closes,
    /// which is between any two tests.
    fn start(folder: &std::path::Path) -> Self {
        use std::io::{BufRead, BufReader};
        use std::process::Stdio;
        let key = folder.join("screen-key");
        write_key(&key).expect("a key for a screen");
        let mut server = Command::new("Xvfb")
            .args(["-displayfd", "1", "-screen", "0", "1280x1024x24"])
            .args(["-noreset", "-nolisten", "tcp", "-auth"])
            .arg(&key)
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
            key,
        }
    }
}

/// An X authority file with one random key. For any host and display, as the server
/// reads it before it has chosen its number. In the lane's private folder.
#[cfg(target_os = "linux")]
fn write_key(path: &std::path::Path) -> std::io::Result<()> {
    use std::io::{Read, Write};
    use std::os::unix::fs::OpenOptionsExt;
    const KIND: &[u8] = b"MIT-MAGIC-COOKIE-1";
    const ANY: [u8; 2] = [0xff, 0xff];
    let mut secret = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut secret)?;
    let mut file = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(&ANY)?;
    for part in [&[], &[], KIND, &secret] {
        file.write_all(&(part.len() as u16).to_be_bytes())?;
        file.write_all(part)?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
impl Drop for Screen {
    fn drop(&mut self) {
        // Asked to end and not killed, so that it removes its lock file and socket.
        // SAFETY: a plain call, for a child that was not collected yet.
        unsafe { libc::kill(self.server.id() as i32, libc::SIGTERM) };
        let until = Instant::now() + STOP;
        while matches!(self.server.try_wait(), Ok(None)) {
            if Instant::now() > until {
                let _ = self.server.kill();
                println!("Xvfb on {} did not end by itself", self.display);
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
