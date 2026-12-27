//! PRD #2662 M9b: the deck's binary in a PTY, its screen parsed by vt100, for
//! the KinD install tests' TUI half.

use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::common;

/// A stand-in `helm` for a deck `team-deck` with the id `k7m2q4xa`: its record
/// of the release is this deck's, in part, as the chart renders it, and every
/// other command succeeds. It appends each call to `calls` beside it.
#[allow(dead_code)]
pub const HELM_WITH_THE_DECKS_RELEASE: &str = r#"#!/bin/sh
echo "helm $*" >> "$(dirname "$0")/calls"
case "$1 $2" in
  'get metadata') echo '{"name":"team-deck","chart":"dot-agent-deck"}' ;;
  'get manifest') printf 'kind: StatefulSet\nmetadata:\n  name: dot-agent-deck-k7m2q4xa\n  labels:\n    deck.devopstoolkit.ai/id: "k7m2q4xa"\n' ;;
esac
exit 0
"#;

/// A program in a PTY, its screen parsed by vt100, for the TUI half.
pub struct Terminal {
    pub child: Box<dyn portable_pty::Child + Send + Sync>,
    _master: Box<dyn MasterPty + Send>,
    writer: Mutex<Box<dyn Write + Send>>,
    grid: Arc<Mutex<vt100::Parser>>,
}

impl Terminal {
    /// Start the deck's binary with `args` in a 45×160 PTY, in `env` only.
    pub fn new(args: &[&str], env: &[(String, String)], cwd: &Path) -> Self {
        Self::sized(args, env, cwd, (45, 160))
    }

    /// [`Self::new`] in a PTY of `(rows, cols)`.
    pub fn sized(
        args: &[&str],
        env: &[(String, String)],
        cwd: &Path,
        (rows, cols): (u16, u16),
    ) -> Self {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut command = CommandBuilder::new(common::contained_deck_binary());
        command.args(args);
        command.env_clear();
        command.cwd(cwd);
        for (key, value) in env {
            command.env(key, value);
        }
        let child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let writer = pair.master.take_writer().unwrap();
        let grid = Arc::new(Mutex::new(dot_agent_deck::vt_grid::parser(rows, cols, 0)));
        let grid_thread = Arc::clone(&grid);
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(size) = reader.read(&mut buffer) {
                if size == 0 {
                    break;
                }
                grid_thread.lock().unwrap().process(&buffer[..size]);
            }
        });
        Self {
            child,
            _master: pair.master,
            writer: Mutex::new(writer),
            grid,
        }
    }

    /// The first answer `read` gives for the screen, within `limit`.
    pub fn read_when<T>(
        &self,
        limit: Duration,
        read: impl Fn(&vt100::Screen) -> Option<T>,
    ) -> Option<T> {
        let found = std::cell::OnceCell::new();
        common::wait_until(limit, || {
            read(self.grid.lock().unwrap().screen()).is_some_and(|it| found.set(it).is_ok())
        });
        found.into_inner()
    }

    /// The screen as it is now.
    pub fn screen(&self) -> String {
        self.grid.lock().unwrap().screen().contents()
    }

    pub fn send(&self, keys: &str) {
        let mut writer = self.writer.lock().unwrap();
        writer.write_all(keys.as_bytes()).unwrap();
        writer.flush().unwrap();
    }

    /// Wait up to `limit` for `needle` on the screen.
    pub fn wait(&self, needle: &str, limit: Duration) {
        assert!(
            self.read_when(limit, |screen| screen
                .contents()
                .contains(needle)
                .then_some(()))
                .is_some(),
            "the TUI must show {needle:?}; screen:\n{}",
            self.screen()
        );
    }

    /// Read the review of a repository's start that is up, to where it takes
    /// an answer, within `limit`.
    pub fn read_to_the_end(&self, limit: Duration) {
        assert!(
            common::wait_until(limit, || {
                let unread = || self.screen().contains("Read it to the end first");
                if unread() {
                    self.send("\x1b[6~"); // PgDn
                    return false;
                }
                // A review takes no answer until it has been up a moment
                // without a key. Looked at again after it: the row that says
                // to read on is drawn last, so a screen half drawn does not
                // have it yet.
                std::thread::sleep(Duration::from_millis(600));
                !unread()
            }),
            "the review must reach its end; screen:\n{}",
            self.screen()
        );
    }

    /// Wait up to `limit` for the screen with the line breaks taken out to
    /// hold `needle`, for a sentence the TUI wraps.
    pub fn wait_unwrapped(&self, needle: &str, limit: Duration) {
        let flat = |s: String| s.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            common::wait_until(limit, || flat(self.screen()).contains(needle)),
            "the TUI must show {needle:?}; screen:\n{}",
            self.screen()
        );
    }

    /// The pids of `kubectl port-forward` processes under this program.
    pub fn port_forwards(&self) -> Vec<i32> {
        let Some(root) = self.child.process_id() else {
            return Vec::new();
        };
        descendants(root as i32)
            .into_iter()
            .filter(|pid| {
                std::fs::read(format!("/proc/{pid}/cmdline"))
                    .map(|c| {
                        let c = String::from_utf8_lossy(&c);
                        c.contains("kubectl") && c.contains("port-forward")
                    })
                    .unwrap_or(false)
            })
            .collect()
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if let Some(pid) = self.child.process_id() {
            // SAFETY: portable-pty gives the child its own session and group;
            // this kills only that group, which this test started.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
        let _ = self.child.wait();
    }
}

/// Every process under `root`, from `/proc`.
pub fn descendants(root: i32) -> Vec<i32> {
    let mut parents: Vec<(i32, i32)> = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        // The fields after the command's closing parenthesis: state, ppid.
        let Some(rest) = stat.rsplit_once(')').map(|(_, r)| r) else {
            continue;
        };
        if let Some(ppid) = rest.split_whitespace().nth(1).and_then(|p| p.parse().ok()) {
            parents.push((pid, ppid));
        }
    }
    let mut found = vec![root];
    let mut i = 0;
    while i < found.len() {
        let parent = found[i];
        found.extend(
            parents
                .iter()
                .filter(|(_, ppid)| *ppid == parent)
                .map(|(pid, _)| *pid),
        );
        i += 1;
    }
    found.remove(0);
    found
}
