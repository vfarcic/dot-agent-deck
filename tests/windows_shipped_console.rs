//! A pane's screen after its size changed, on the console the desktop app ships
//! and on Windows' own (PRD #2829).
//!
//! Windows' own console draws its whole screen again after a resize. The shipped
//! one writes nothing then, so a viewer that attached afterwards, as every pane
//! of the app does, saw an empty `cmd`, and PowerShell went on at the top of an
//! empty screen.
#![cfg(windows)]

#[path = "support/windows_deck.rs"]
mod windows_deck;

use std::time::{Duration, Instant};

use dot_agent_deck::daemon_client::StartAgentOptions;
use spec::spec;
use windows_deck::{Daemon, Pane, Start, WAIT};

const SPAWNED: (u16, u16) = (24, 80);
const RESIZED: (u16, u16) = (30, 100);

fn size(cells: u16) -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(cells).expect("a size")
}

/// A viewer's terminal, which answers where its cursor is, as a real one does.
struct Terminal<'a> {
    pane: Pane<'a>,
    parser: vt100::Parser,
    raw: Vec<u8>,
    attached: Instant,
    /// When output last came.
    last: Option<Instant>,
}

impl<'a> Terminal<'a> {
    fn attach(daemon: &'a Daemon, agent: &str, (rows, cols): (u16, u16)) -> Self {
        Self {
            pane: daemon.pane(agent),
            parser: vt100::Parser::new(size(rows), size(cols), 0),
            raw: Vec::new(),
            attached: Instant::now(),
            last: None,
        }
    }

    /// Take what comes until `ends`, or until `limit`.
    fn watch(&mut self, limit: Duration, ends: impl Fn(&str) -> bool) -> bool {
        const ASKS_CURSOR: &[u8] = b"\x1b[6n";
        let deadline = Instant::now() + limit;
        while !ends(&self.text()) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            let Some(bytes) = self.pane.next(left.min(Duration::from_millis(200))) else {
                continue;
            };
            self.last = Some(Instant::now());
            for byte in bytes {
                self.raw.push(byte);
                self.parser.process(&[byte]);
                if self.raw.ends_with(ASKS_CURSOR) {
                    let (row, col) = self.parser.screen().cursor_position();
                    self.pane
                        .type_bytes(format!("\x1b[{};{}R", row + 1, col + 1).as_bytes());
                }
            }
        }
        true
    }

    fn text(&self) -> String {
        self.parser.screen().contents()
    }

    /// What came and when, for a failed test's output. What the deck recorded
    /// of the pane is printed below it.
    fn came(&self) -> String {
        format!(
            "the viewer shows {:?}, from {:?}; attached {:?} ago, last output {:?} after that",
            self.text(),
            String::from_utf8_lossy(&self.raw),
            self.attached.elapsed(),
            self.last.map(|last| last - self.attached),
        )
    }
}

/// Start `shell` in a pane, change the pane's size once `prompt` is there, and
/// attach a second viewer: it shows `banner` and the prompt, and a command typed
/// into it is answered below them.
fn a_shell_keeps_its_screen(shipped: bool, shell: &str, banner: &str, prompt: &str) {
    let daemon = if shipped {
        let Some(daemon) = Daemon::start_with_shipped_console(Start::Detached, &[]) else {
            return;
        };
        daemon
    } else {
        Daemon::start_installed(Start::Detached, &[])
    };
    let agent = daemon.start_agent_with(StartAgentOptions {
        command: Some(shell.to_string()),
        rows: SPAWNED.0,
        cols: SPAWNED.1,
        ..StartAgentOptions::default()
    });
    let at_prompt = |text: &str| text.contains(banner) && text.trim_end().ends_with(prompt);
    let mut first = Terminal::attach(&daemon, &agent, SPAWNED);
    assert!(first.watch(WAIT, at_prompt), "{shell}: {}", first.came());

    let before = first.raw.len();
    daemon
        .runtime
        .block_on(daemon.client().resize_agent(&agent, RESIZED.0, RESIZED.1))
        .expect("resize the pane");
    first.watch(Duration::from_secs(2), |_| false);
    let after = String::from_utf8_lossy(&first.raw[before..]).into_owned();
    println!("{shell}, shipped console {shipped}: after the resize came {after:?}");
    // What the second viewer shows is the deck's doing only where the console
    // did not draw it again.
    if shipped {
        assert!(
            !after.contains(banner),
            "the console draws again: {after:?}"
        );
    }

    let mut second = Terminal::attach(&daemon, &agent, RESIZED);
    assert!(
        second.watch(Duration::from_secs(5), at_prompt),
        "{shell}: attached after the resize: {}",
        second.came()
    );
    second.pane.type_bytes(b"echo typed-after-the-resize\r");
    let answered = |text: &str| {
        text.lines()
            .any(|line| line.trim() == "typed-after-the-resize")
            && text.trim_end().ends_with(prompt)
    };
    assert!(second.watch(WAIT, answered), "{shell}: {}", second.came());
    let text = second.text();
    assert_eq!(text.matches(banner).count(), 1, "{shell}: {text}");
    let line = |needle: &str| text.lines().position(|line| line.contains(needle));
    assert!(line(banner) < line("echo typed-after"), "{shell}: {text}");
}

const CMD: (&str, &str, &str) = ("cmd.exe /d", "Microsoft Windows [", ">");
// By its path, because the daemon here has only System32 on its `PATH`.
const POWERSHELL: (&str, &str, &str) = (
    r"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile",
    "Windows PowerShell",
    ">",
);

/// Scenario: Start `cmd` in a pane on the console the desktop app ships, change the pane's size, and attach a window. The window shows the banner and the prompt, though the console draws nothing after the change, and a command typed there is answered below them.
#[spec("pane/windows-console/001")]
#[test]
fn windows_console_001_cmd_on_the_shipped_console_keeps_its_screen() {
    a_shell_keeps_its_screen(true, CMD.0, CMD.1, CMD.2);
}

/// Scenario: The same with Windows PowerShell, which asks the window where its cursor is and goes on from there: its first lines stay.
#[spec("pane/windows-console/002")]
#[test]
fn windows_console_002_powershell_on_the_shipped_console_keeps_its_screen() {
    a_shell_keeps_its_screen(true, POWERSHELL.0, POWERSHELL.1, POWERSHELL.2);
}

/// Scenario: Start `cmd` and then Windows PowerShell in a pane on Windows' own console, which draws its screen again after a size change, change the size, and attach a window. It shows each banner once and the prompt, and a typed command is answered below them.
#[spec("pane/windows-console/003")]
#[test]
fn windows_console_003_windows_own_console_shows_each_line_once() {
    for (shell, banner, prompt) in [CMD, POWERSHELL] {
        a_shell_keeps_its_screen(false, shell, banner, prompt);
    }
}
