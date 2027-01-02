//! A stand-in for a coding agent in a Windows pane (PRD #2828): the test
//! binary itself, run again in the pane. It draws the screen the deck knows
//! its agent by, reads its keys from the console and writes down each one,
//! redraws its input box with what it holds, and on Enter submits it as the
//! agent does, running the deck's real hooks.
//!
//! It sets its console's input mode as it is told, which is what the tests are
//! about, and reads its keys with `ReadConsoleInputExW`, which answers the same
//! in either mode. So an Enter the deck should not have pressed is written
//! down whatever the mode.

/// Rows and columns of a stand-in's pane. Wide, so that the deck's notice,
/// which names the deck by its whole path, stays on one row.
pub const ROWS: u16 = 30;
pub const COLS: u16 = 200;

/// The agent a stand-in plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plays {
    /// Claude Code 2.1.353.
    Claude,
    /// Codex 0.179.0.
    Codex,
}

impl Plays {
    /// Its name on the deck's command line.
    pub fn name(self) -> &'static str {
        match self {
            Plays::Claude => "claude-code",
            Plays::Codex => "codex",
        }
    }

    /// Its whole screen at `cols` columns, the cursor right after what its
    /// input box holds. What ConPTY makes of the real ones is in
    /// `tests/fixtures/claude-inbox/conpty` and `codex-inbox/conpty`.
    pub fn screen(self, composer: &str, transcript: &[String], cols: usize) -> String {
        let mut rows = vec![String::new(); usize::from(ROWS)];
        let shown = &transcript[transcript.len().saturating_sub(9)..];
        let prompt = match self {
            Plays::Claude => {
                rows[1] = format!("{}\x1b[1mClaude Code\x1b[22m v2.1.353", " ".repeat(11));
                for (i, message) in shown.iter().enumerate() {
                    rows[3 + i * 2] = format!("\x1b[48;5;237m❯ {message}\x1b[m");
                }
                let rule = "─".repeat(cols);
                rows[24] = rule.clone();
                rows[26] = rule;
                rows[27] = "  ? for shortcuts".into();
                let held = match composer {
                    "" => "\x1b[2mTry \"fix the bug\"\x1b[22m",
                    text => text,
                };
                rows[25] = format!("❯\u{a0}{held}");
                26
            }
            Plays::Codex => {
                rows[1] = "  >_ \x1b[1mOpenAI Codex\x1b[22m\x1b[2m (v0.179.0)\x1b[22m".to_string();
                for (i, message) in shown.iter().enumerate() {
                    rows[3 + i * 2] = format!("\x1b[2m›\x1b[22m {message}");
                }
                // The warning Codex shows in a deck's pane, aligned right one
                // blank short of the edge, as in the recordings under
                // `tests/fixtures/codex-inbox/conpty/resize`: through ConPTY
                // it is how the deck sees that Codex drew for a new size.
                let (footer, notice) = ("  ? for shortcuts", "⚠ 1 warning · f2 to view ");
                let gap = cols.saturating_sub(footer.chars().count() + notice.chars().count());
                rows[29] = format!(
                    "  \x1b[1m?\x1b[22m for shortcuts{}⚠ 1 warning · \x1b[1mf2\x1b[22m to view ",
                    " ".repeat(gap)
                );
                let held = match composer {
                    "" => "\x1b[2mAsk Codex to do anything\x1b[22m",
                    text => text,
                };
                rows[27] = format!("\x1b[1m›\x1b[22m {held}");
                28
            }
        };
        let mut out = String::from("\x1b[?25l");
        for (i, row) in rows.iter().enumerate() {
            // Cleared first: a row that fills the pane leaves the cursor on
            // its last cell, where clearing after it would take that cell.
            out.push_str(&format!("\x1b[{};1H\x1b[m\x1b[K{row}", i + 1));
        }
        out.push_str(&format!(
            "\x1b[m\x1b[{prompt};{}H\x1b[?25h",
            3 + composer.chars().count()
        ));
        out
    }
}

/// What the keys did to the input box.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Typed {
    /// The box holds something else now.
    pub changed: bool,
    /// What each Enter submitted.
    pub submitted: Vec<String>,
}

/// The input box: what it holds, and what is still open of a key sequence or
/// a paste.
#[derive(Debug, Default)]
pub struct Composer {
    pub text: String,
    sequence: Option<String>,
    pasting: bool,
}

impl Composer {
    /// Take `keys` as they came from the console.
    pub fn take(&mut self, keys: &str) -> Typed {
        let mut typed = Typed::default();
        for key in keys.chars() {
            if let Some(mut sequence) = self.sequence.take() {
                sequence.push(key);
                let ended =
                    !sequence.starts_with('[') || (sequence.len() > 1 && matches!(key, '@'..='~'));
                match sequence.as_str() {
                    "[200~" => self.pasting = true,
                    "[201~" => self.pasting = false,
                    _ if !ended => self.sequence = Some(sequence),
                    _ => {}
                }
                continue;
            }
            match key {
                '\x1b' => self.sequence = Some(String::new()),
                '\r' if !self.pasting => {
                    if !self.text.is_empty() {
                        typed.submitted.push(std::mem::take(&mut self.text));
                    }
                }
                '\r' | '\n' => {
                    self.text.push(' ');
                    typed.changed = true;
                }
                '\x7f' | '\x08' => typed.changed |= self.text.pop().is_some(),
                key if key.is_control() => {}
                key => {
                    self.text.push(key);
                    typed.changed = true;
                }
            }
        }
        typed
    }
}

/// Undoes the form a console gives each key once its program turned on
/// `CSI ? 9001 h`, as Codex does: `CSI Vk ; Sc ; Uc ; Kd ; Cs ; Rc _`, `Uc`
/// being the UTF-16 unit and `Kd` 1 for a key that goes down.
#[derive(Debug, Default)]
pub struct Records {
    open: String,
}

impl Records {
    /// `keys`, what one read of the console gave, with each such record as the
    /// character it stands for. A read can end right after a record's ESC, so
    /// an ESC at its end is the Escape key only once a read gives nothing more.
    pub fn plain(&mut self, keys: &str) -> String {
        if keys.is_empty() && self.open == "\x1b" {
            return std::mem::take(&mut self.open);
        }
        let mut units: Vec<u16> = Vec::new();
        for key in keys.chars() {
            if key == '\x1b' {
                units.extend(std::mem::take(&mut self.open).encode_utf16());
            }
            self.open.push(key);
            let inside = match self.open.as_str() {
                "\x1b" | "\x1b[" => continue,
                open => open.strip_prefix("\x1b["),
            };
            let Some(inside) = inside else {
                units.extend(std::mem::take(&mut self.open).encode_utf16());
                continue;
            };
            if key.is_ascii_digit() || key == ';' {
                continue;
            }
            let numbers: Vec<u32> = inside
                .trim_end_matches('_')
                .split(';')
                .map(|n| n.parse().unwrap_or(0))
                .collect();
            if key == '_' && numbers.len() >= 4 {
                if let (Ok(unit @ 1..), 1) = (u16::try_from(numbers[2]), numbers[3]) {
                    units.push(unit);
                }
                self.open.clear();
            } else {
                units.extend(std::mem::take(&mut self.open).encode_utf16());
            }
        }
        String::from_utf16_lossy(&units)
    }
}

#[cfg(windows)]
pub use windows::*;

#[cfg(windows)]
mod windows {
    use std::fs::OpenOptions;
    use std::io::Write as _;
    use std::os::windows::io::AsRawHandle as _;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, INPUT_RECORD, KEY_EVENT, SetConsoleMode, WINDOW_BUFFER_SIZE_EVENT,
        WriteConsoleW,
    };
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    use super::{COLS, Composer, Plays, Records};

    // `windows-sys` does not have it, nor do Windows' import libraries: it is
    // looked up in the system's own library.
    #[link(name = "kernel32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn ReadConsoleInputExW(
            input: HANDLE,
            records: *mut INPUT_RECORD,
            length: u32,
            read: *mut u32,
            flags: u16,
        ) -> i32;
    }
    /// Answer at once, with no event when there is none.
    const CONSOLE_READ_NOWAIT: u16 = 0x2;

    /// Names the folder a stand-in shares with its test; set only for one.
    pub const DIR: &str = "DAD_TEST_AGENT_DIR";
    /// The agent it plays, by [`Plays::name`].
    pub const AGENT: &str = "DAD_TEST_AGENT_PLAYS";
    /// The deck's program, whose hooks it runs; without it, it runs none.
    pub const DECK: &str = "DAD_TEST_AGENT_DECK";
    /// The conversation it says it is in; without it, one named after the agent.
    pub const SESSION: &str = "DAD_TEST_AGENT_SESSION";
    /// How it says that conversation began; without it, as a new one.
    pub const SOURCE: &str = "DAD_TEST_AGENT_SOURCE";
    /// Set when it starts with line editing on.
    pub const EDITS_LINES: &str = "DAD_TEST_AGENT_EDITS_LINES";
    /// Set when it asks its terminal whether it reads OSC 7501, and then
    /// whether to trust its folder, before its session starts.
    pub const ASKS_TRUST: &str = "DAD_TEST_AGENT_ASKS_TRUST";
    /// Set when it asks something before its first screen and waits for a key,
    /// which it writes to `answered`.
    pub const ASKS_FIRST: &str = "DAD_TEST_AGENT_ASKS_FIRST";
    /// What its input box has to end on for it to turn line editing on,
    /// before it draws the box again.
    pub const EDITS_LINES_AT: &str = "DAD_TEST_AGENT_EDITS_LINES_AT";
    /// Set when its console is to hand it a paste as single keys, as an older
    /// Codex has it.
    pub const PASTES_AS_KEYS: &str = "DAD_TEST_AGENT_PASTES_AS_KEYS";
    /// Set when it asks its console whether pastes arrive as such, and has
    /// them so only where the console says yes, as Codex 0.178.0 does.
    pub const ASKS_PASTES: &str = "DAD_TEST_AGENT_ASKS_PASTES";

    // `ENABLE_LINE_INPUT` and `ENABLE_ECHO_INPUT`: the two the deck asks about.
    const LINE_EDITING: u32 = 0x2 | 0x4;
    // `ENABLE_WINDOW_INPUT` and `ENABLE_VIRTUAL_TERMINAL_INPUT`, the mode Claude
    // Code was measured running in. The second keeps a paste's markers.
    const RAW: u32 = 0x8;
    const PASTES: u32 = 0x200;
    // Processed, wrapping, VT output that a line feed does not return.
    const OUTPUT: u32 = 0x1 | 0x2 | 0x4 | 0x8;

    struct Console {
        input: std::fs::File,
        output: std::fs::File,
        /// A paste arrives with its markers.
        pastes: std::cell::Cell<bool>,
        edits_lines: std::cell::Cell<bool>,
    }

    impl Console {
        fn open() -> Self {
            let open = |name: &str| {
                OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(name)
                    .unwrap_or_else(|e| panic!("open {name}: {e}"))
            };
            let console = Self {
                input: open("CONIN$"),
                output: open("CONOUT$"),
                pastes: std::cell::Cell::new(true),
                edits_lines: std::cell::Cell::new(false),
            };
            set_mode(&console.output, OUTPUT);
            console
        }

        fn edit_lines(&self, on: bool) {
            self.edits_lines.set(on);
            self.set_input();
        }

        fn take_pastes(&self, on: bool) {
            self.pastes.set(on);
            self.set_input();
        }

        fn set_input(&self) {
            let mut mode = RAW;
            if self.pastes.get() {
                mode |= PASTES;
            }
            if self.edits_lines.get() {
                mode |= LINE_EDITING;
            }
            set_mode(&self.input, mode);
        }

        /// Write `text` in one call, so ConPTY never draws half a screen.
        fn write(&self, text: &str) {
            let text: Vec<u16> = text.encode_utf16().collect();
            let mut done = 0;
            // SAFETY: the buffer and its true length, an out-parameter, and
            // the null the call asks for last.
            let written = unsafe {
                WriteConsoleW(
                    self.output.as_raw_handle(),
                    text.as_ptr().cast(),
                    text.len() as u32,
                    &mut done,
                    std::ptr::null(),
                )
            };
            assert_ne!(written, 0, "{}", std::io::Error::last_os_error());
            assert_eq!(done as usize, text.len(), "the console took part of it");
        }

        /// The keys pressed within a short wait, and whether the pane's size
        /// changed.
        fn keys(&self) -> (String, bool) {
            // SAFETY: the handle is open for the whole call.
            if unsafe { WaitForSingleObject(self.input.as_raw_handle(), 50) } != WAIT_OBJECT_0 {
                return (String::new(), false);
            }
            // SAFETY: a record is plain old data for which zeroes are valid.
            let mut records: [INPUT_RECORD; 512] = unsafe { std::mem::zeroed() };
            let mut count = 0;
            // The event that ended the wait may be gone, and a read that waits
            // for the next one would keep the stand-in from taking orders.
            // SAFETY: the buffer, its true length and an out-parameter.
            let read = unsafe {
                ReadConsoleInputExW(
                    self.input.as_raw_handle(),
                    records.as_mut_ptr(),
                    records.len() as u32,
                    &mut count,
                    CONSOLE_READ_NOWAIT,
                )
            };
            assert_ne!(read, 0, "{}", std::io::Error::last_os_error());
            if count == 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
            let mut keys = Vec::new();
            let mut resized = false;
            for record in &records[..count as usize] {
                match u32::from(record.EventType) {
                    KEY_EVENT => {
                        // SAFETY: the type says which member is set, and a key
                        // read with the W function holds a UTF-16 unit.
                        let (down, repeat, unit) = unsafe {
                            let key = &record.Event.KeyEvent;
                            (key.bKeyDown != 0, key.wRepeatCount, key.uChar.UnicodeChar)
                        };
                        if down && unit != 0 {
                            keys.extend(std::iter::repeat_n(unit, usize::from(repeat.max(1))));
                        }
                    }
                    WINDOW_BUFFER_SIZE_EVENT => resized = true,
                    _ => {}
                }
            }
            (String::from_utf16_lossy(&keys), resized)
        }
    }

    fn set_mode(file: &std::fs::File, mode: u32) {
        let mut now = 0;
        // SAFETY: the handle is open, and the second call gets an
        // out-parameter.
        let set = unsafe {
            SetConsoleMode(file.as_raw_handle(), mode) != 0
                && GetConsoleMode(file.as_raw_handle(), &mut now) != 0
        };
        assert!(
            set,
            "set mode {mode:#x}: {}",
            std::io::Error::last_os_error()
        );
        assert_eq!(now, mode, "the console keeps another mode");
    }

    fn append(dir: &Path, name: &str, text: &str) {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(name))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        file.write_all(text.as_bytes())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
    }

    /// Run the deck's hook for `event` as the agent does, and answer what it
    /// printed. How it went is in `hooks`.
    fn hook(dir: &Path, plays: Plays, event: &str, more: Value) -> Value {
        let Some(deck) = std::env::var_os(DECK) else {
            return Value::Null;
        };
        let mut payload = json!({
            "session_id": std::env::var(SESSION)
                .unwrap_or_else(|_| format!("{}-session", plays.name())),
            "hook_event_name": event,
            "cwd": std::env::current_dir().expect("a working folder"),
        });
        if plays == Plays::Claude {
            payload["transcript_path"] = json!(dir.join("session.jsonl"));
        }
        for (name, value) in more.as_object().into_iter().flatten() {
            payload[name] = value.clone();
        }
        let mut child = Command::new(deck)
            .args(["hook", "--agent", plays.name()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start the hook");
        let mut stdin = child.stdin.take().expect("piped");
        let _ = stdin.write_all(payload.to_string().as_bytes());
        drop(stdin);
        let output = child.wait_with_output().expect("wait for the hook");
        append(dir, "hooks", &format!("{event}: {output:?}\n"));
        serde_json::from_slice(&output.stdout).unwrap_or_default()
    }

    /// Ask as Claude Code 2.1.358 does in a folder it has not started in: first
    /// whether its terminal reads OSC 7501, then, only of one that says so,
    /// whether to trust the folder, until the file `trusted` is there.
    ///
    /// Claude Code ends its queries with `CSI c` and takes the answer to that one
    /// to mean that no other is coming. ConPTY gives it itself, about 0.1 ms
    /// after the write on GitHub's Windows runner and 1.8 to 2.4 ms after it on a
    /// Windows Server 2025 VM. So the deck answers what Claude Code writes before
    /// its queries, and this waits for that answer before it asks, however long
    /// the machine takes. Claude Code does not wait: whether the answer is in time
    /// for it depends on the machine, and this does not show it.
    ///
    /// The answer is in `answer`, and whatever else came in, but for ConPTY's own
    /// answer, in `at-the-question`.
    fn ask_whether_to_trust(dir: &Path, console: &Console) {
        let wait = |mut done: Box<dyn FnMut(&str) -> bool>, limit: u64| {
            let started = Instant::now();
            let mut taken = String::new();
            while !done(&taken) && started.elapsed() < Duration::from_secs(limit) {
                taken.push_str(&console.keys().0);
            }
            taken
        };
        console.write("\x1b[?25l\x1b[?2004h\x1b[?2031h\x1b[?1004h");
        let ends = |taken: &str| taken.find("\x1b\\").map(|at| at + 2);
        let taken = wait(Box::new(move |taken| ends(taken).is_some()), 20);
        let (answer, early) = taken.split_at(ends(&taken).unwrap_or(taken.len()));
        append(dir, "answer.partial", answer);
        std::fs::rename(dir.join("answer.partial"), dir.join("answer")).expect("the answer");
        if !answer.starts_with("\x1b]7501;?:") {
            return;
        }
        console.write("\x1b[>0q\x1b[?u\x1b]7501;?\x07");
        console.write("\x1b[c");
        let conptys = |taken: &str| {
            let at = taken.find("\x1b[?")?;
            let answer = &taken[at + 3..];
            let end = answer.find(|c: char| !c.is_ascii_digit() && c != ';')?;
            answer[end..]
                .starts_with('c')
                .then_some(at..at + 3 + end + 1)
        };
        let mut rest = wait(Box::new(move |taken| conptys(taken).is_some()), 20);
        if let Some(conptys) = conptys(&rest) {
            rest.replace_range(conptys, "");
        }
        console.write(
            "\x1b]7501;state=blocked:app=claude-code:kind=permission:msg=dHJ1c3QgdGhpcyBmb2xkZXI=\x07",
        );
        let trusted = dir.join("trusted");
        let typed = wait(Box::new(move |_| trusted.exists()), 200);
        append(dir, "at-the-question", &format!("{early}{rest}{typed}"));
        console.write("\x1b]7501;state=clear\x07");
    }

    /// Ask the console how it hands pastes over, as Codex 0.178.0 does
    /// (`codex-rs/tui/src/tui/windows_console.rs`): on one that knows both
    /// bracketed paste and `CSI ? 9001 h`, turn the second on and have escape
    /// sequences come through; on any other, leave a paste to arrive as keys.
    /// The answers are in `pastes-answer`.
    fn ask_about_pastes(dir: &Path, console: &Console) {
        console.take_pastes(false);
        console.write("\x1b[?2004h\x1b[?2004$p\x1b[?9001$p\x1b[c");
        let started = Instant::now();
        let mut answers = String::new();
        // The answer to `CSI c`, which every console gives, comes last.
        let ended = |answers: &str| {
            answers
                .rsplit_once("\x1b[?")
                .is_some_and(|(_, last)| last.ends_with('c'))
        };
        // The shipped console leaves `CSI c` to a viewer, so nothing may come.
        let both = |answers: &str| {
            ["2004", "9001"]
                .iter()
                .all(|mode| answers.contains(&format!("\x1b[?{mode};")))
        };
        let mut answered = None;
        while !ended(&answers) && started.elapsed() < Duration::from_secs(5) {
            answers.push_str(&console.keys().0);
            if both(&answers) {
                answered.get_or_insert_with(|| started.elapsed());
            }
        }
        let says = |mode: &str, states: [&str; 2]| {
            states
                .iter()
                .any(|state| answers.contains(&format!("\x1b[?{mode};{state}$y")))
        };
        // Codex waits this long.
        let in_time = answered.is_some_and(|after: Duration| after < Duration::from_millis(250));
        let framed = in_time && says("2004", ["1", "3"]) && says("9001", ["1", "2"]);
        if framed {
            console.write("\x1b[?9001h");
            console.take_pastes(true);
        }
        append(
            dir,
            "pastes-answer",
            &format!("{framed} after {answered:?}: {answers:?}"),
        );
    }

    /// Run the deck with the arguments `run` in its folder lists, as an agent
    /// runs a command, and leave how it went in `ran`.
    pub fn run_an_order(dir: &Path) {
        let Ok(order) = std::fs::read(dir.join("run")) else {
            return;
        };
        let args: Vec<String> = serde_json::from_slice(&order).expect("a list of arguments");
        // Before it runs, so that an order still there was never taken.
        std::fs::remove_file(dir.join("run")).expect("take the order");
        let output = Command::new(std::env::var_os(DECK).expect("the deck's program"))
            .args(&args)
            .stdin(Stdio::null())
            .output()
            .expect("run the deck");
        append(dir, "ran", &format!("{args:?}: {output:?}\n"));
    }

    /// Submit `text` as the agent does: its prompt hook, what that adds shown
    /// in the session's transcript, and its turn-end hook, unless the turn is
    /// to go on.
    fn submit(dir: &Path, plays: Plays, text: &str) {
        let answer = hook(dir, plays, "UserPromptSubmit", json!({"prompt": text}));
        if let Some(context) = answer["hookSpecificOutput"]["additionalContext"].as_str() {
            append(dir, "taken", context);
            let taken = json!({"type": "attachment", "attachment": {
                "type": "hook_additional_context", "content": [context],
                "hookName": "UserPromptSubmit", "hookEvent": "UserPromptSubmit"}});
            append(dir, "session.jsonl", &format!("{taken}\n"));
        }
        if !dir.join("keep-working").exists() {
            hook(dir, plays, "Stop", json!({}));
        }
    }

    /// End the turn as Claude Code ends one its user interrupted: with a record
    /// in the session's transcript, and no hook.
    fn interrupt(dir: &Path) {
        let record = json!({"type": "user", "isSidechain": false,
            "timestamp": chrono::Utc::now().to_rfc3339(),
            "message": {"role": "user", "content": [
                {"type": "text", "text": "[Request interrupted by user]"}]}});
        append(dir, "session.jsonl", &format!("{record}\n"));
    }

    /// Be the agent until the pane closes, or for four minutes. Does nothing
    /// in a process that was not started as a stand-in.
    ///
    /// In its folder: `keys` (each character it was sent), `taken` (what its
    /// prompt hook handed it), `hooks` (how each hook went), and a line in `ready`
    /// each time it has drawn its first screen and, as Claude Code, reported its
    /// start.
    /// A file `raw`, `edits-lines` or `takes-pastes` put there sets the input
    /// mode, and is gone once it is set; a file `run`, a JSON list, has it run the deck with
    /// those arguments, and how that went is in `ran`; while a file
    /// `keep-working` is there, a turn it starts does not end; a file
    /// `interrupt` has it end that turn as an interrupted one, and both are gone
    /// then; a file `end` ends it at once, its box still drawn.
    pub fn be_an_agent() {
        let Some(dir) = std::env::var_os(DIR).map(PathBuf::from) else {
            return;
        };
        let plays = [Plays::Claude, Plays::Codex]
            .into_iter()
            .find(|plays| std::env::var(AGENT).is_ok_and(|name| name == plays.name()))
            .expect("an agent to play");
        let edits_lines_at = std::env::var(EDITS_LINES_AT).ok();
        let console = Console::open();
        console.edit_lines(std::env::var_os(EDITS_LINES).is_some());
        console.take_pastes(std::env::var_os(PASTES_AS_KEYS).is_none());
        append(
            &dir,
            "session.jsonl",
            "{\"type\":\"summary\",\"summary\":\"earlier\"}\n",
        );
        append(&dir, "keys", "");

        let mut composer = Composer::default();
        let mut records = Records::default();
        let mut transcript = Vec::new();
        // `cleared` goes in the same write as the screen, as the real agents
        // write a redraw: a write of its own lets ConPTY repaint the empty
        // screen in between, which the deck takes for its repaint of the old
        // one.
        let draw = |composer: &Composer, transcript: &[String], cleared: &str| {
            let screen = plays.screen(&composer.text, transcript, usize::from(COLS));
            console.write(&format!("{cleared}{screen}"));
        };
        if std::env::var_os(ASKS_TRUST).is_some() {
            ask_whether_to_trust(&dir, &console);
        }
        if std::env::var_os(ASKS_FIRST).is_some() {
            console.write("Do you trust this folder? Press Enter to continue.");
            let mut answered = String::new();
            while answered.is_empty() {
                answered = console.keys().0;
            }
            append(&dir, "answered", &answered);
        }
        if std::env::var_os(ASKS_PASTES).is_some() {
            ask_about_pastes(&dir, &console);
        }
        // Its own screen, and pastes marked as such, which a typed press needs.
        console.write("\x1b[?1049h\x1b[2J\x1b[?2004h");
        draw(&composer, &transcript, "");
        // Codex's first hook comes with its first prompt.
        if plays == Plays::Claude {
            let source = std::env::var(SOURCE).unwrap_or_else(|_| "startup".into());
            hook(&dir, plays, "SessionStart", json!({"source": source}));
        }
        append(&dir, "ready", "ready\n");

        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(240) {
            for (name, on) in [("raw", false), ("edits-lines", true)] {
                if dir.join(name).exists() {
                    console.edit_lines(on);
                    std::fs::remove_file(dir.join(name)).expect("take the order");
                }
            }
            if dir.join("takes-pastes").exists() {
                console.take_pastes(true);
                std::fs::remove_file(dir.join("takes-pastes")).expect("take the order");
            }
            if dir.join("end").exists() {
                // As a kill ends it: the screen stays as it is.
                std::process::exit(1);
            }
            run_an_order(&dir);
            if dir.join("interrupt").exists() {
                std::fs::remove_file(dir.join("keep-working")).expect("a turn that goes on");
                interrupt(&dir);
                std::fs::remove_file(dir.join("interrupt")).expect("take the order");
            }
            let (keys, resized) = console.keys();
            let keys = records.plain(&keys);
            if !keys.is_empty() {
                append(&dir, "keys", &keys);
            }
            let typed = composer.take(&keys);
            if edits_lines_at
                .as_ref()
                .is_some_and(|at| typed.changed && composer.text.ends_with(at.as_str()))
            {
                console.edit_lines(true);
            }
            transcript.extend(typed.submitted.iter().cloned());
            if typed.changed || resized || !typed.submitted.is_empty() {
                draw(
                    &composer,
                    &transcript,
                    if resized { "\x1b[2J\x1b[H" } else { "" },
                );
            }
            for text in &typed.submitted {
                submit(&dir, plays, text);
            }
        }
    }
}
