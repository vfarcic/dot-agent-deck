//! Whether the program in a Windows pane reads single keys (PRD #2828).
//!
//! The deck types into a pane only while the program there takes its input key
//! by key and echoes nothing itself. On Unix the pane's PTY master answers
//! that at once. On Windows only a process attached to the pane's console can
//! ask, and the daemon must not attach itself: closing a pane ends every
//! process attached to its console. So one helper process per daemon, the
//! deck's own program run as `console-mode-reader` ([`helper`]), attaches,
//! reads and detaches for each question.
//!
//! [`Reader`] is the daemon's side of it. It starts the helper for the first
//! question, asks one at a time on a thread of its own, and starts another
//! helper after one that died, went quiet or answered something else than it
//! was asked. A question is asked for a [`Pane`], which keeps its newest
//! [`Reading`].
//!
//! **A reading counts for a step only if it was started after the step was
//! asked for** ([`Pane::for_step`]). On Unix each step reads the mode at the
//! moment it decides; a reading from before the step would let an agent exit
//! to a shell in between, and the shell would run the deck's line at Enter.
//! Anything but a good reading is no reading, and without one nothing is
//! typed.

use std::io::{self, BufRead, Write};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::input_mode::ModeClause;

#[cfg(windows)]
pub mod helper;

/// The format of the lines between the daemon and the helper. An upgrade can
/// replace the program file under a running daemon, whose next helper is then
/// a newer one: it is used only if it speaks this format.
pub const FORMAT: u32 = 1;

/// How long one question may take, and how long a step waits for its reading.
pub const ANSWER_WAIT: Duration = Duration::from_millis(500);

/// How often the mode is read between the steps of a ring or a press.
pub const BETWEEN_STEPS: Duration = Duration::from_millis(25);

/// How often it is read while a message waits, for the card to say why.
pub const WHILE_WAITING: Duration = Duration::from_secs(1);

/// The longest a pane whose readings keep failing waits for the next one, so
/// it does not hold up the other panes.
const MAX_BACKOFF: Duration = Duration::from_secs(2);

/// The helper's first line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub format: u32,
}

/// One question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub nonce: u64,
    pub generation: String,
    /// A process attached to the console to read, and when it started.
    pub pid: u32,
    pub start: u64,
    /// A process that must not be attached to it: Codex's wrapper, so that
    /// the pane's own console is not read for the inner one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not: Option<u32>,
}

/// The helper's answer. It repeats what it was asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub nonce: u64,
    pub generation: String,
    pub pid: u32,
    pub start: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub echo: Option<bool>,
    /// Whether the console gives its programs escape sequences as they are.
    /// Additive: an answer without it is one that did not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vt: Option<bool>,
    /// Why there is no reading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Answer {
    fn answers(&self, request: &Request) -> bool {
        self.nonce == request.nonce
            && self.generation == request.generation
            && self.pid == request.pid
            && self.start == request.start
    }
}

/// A running helper: where questions go, where answers come from, and how to
/// end it.
pub struct Link {
    pub requests: Box<dyn Write + Send>,
    pub answers: Box<dyn BufRead + Send>,
    pub end: Box<dyn FnMut() + Send>,
}

type Open = Box<dyn Fn() -> io::Result<Link> + Send + Sync>;

/// The daemon's one reader. Clones share it.
#[derive(Clone)]
pub struct Reader {
    shared: Arc<Shared>,
}

struct Shared {
    open: Open,
    /// The panes with a question waiting, taken by the one thread that asks.
    queue: OnceLock<Mutex<Sender<Arc<PaneState>>>>,
}

impl std::fmt::Debug for Reader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Reader")
    }
}

impl Reader {
    /// The reader a daemon uses: its helper is this program, started for the
    /// first question. Nothing names another program in its place.
    #[cfg(windows)]
    pub fn of_this_program() -> Self {
        Self::opening(helper::start)
    }

    /// A reader whose helpers `open` starts.
    #[cfg(test)]
    pub fn with_links(open: impl Fn() -> io::Result<Link> + Send + Sync + 'static) -> Self {
        Self::opening(open)
    }

    #[cfg(any(windows, test))]
    fn opening(open: impl Fn() -> io::Result<Link> + Send + Sync + 'static) -> Self {
        Self {
            shared: Arc::new(Shared {
                open: Box::new(open),
                queue: OnceLock::new(),
            }),
        }
    }

    /// Have `pane` read, as soon as the questions before it are answered.
    /// `false` when nobody will: the thread that asks could not be started.
    /// The caller holds `pane`'s readings, so this does not touch them.
    #[must_use]
    fn ask(&self, pane: &Arc<PaneState>) -> bool {
        let queue = self.shared.queue.get_or_init(|| {
            let (tx, rx) = channel::<Arc<PaneState>>();
            // Weak, so the thread ends with the last clone of the reader
            // rather than keeping it, and its helper, alive.
            let shared = Arc::downgrade(&self.shared);
            let started = std::thread::Builder::new()
                .name("console-mode".into())
                .spawn(move || {
                    let mut helper = None;
                    while let Ok(pane) = rx.recv() {
                        let Some(shared) = shared.upgrade() else {
                            break;
                        };
                        read_one(&shared.open, &mut helper, &pane);
                    }
                });
            if let Err(error) = started {
                // The receiver went with the thread that never ran, so every
                // question below finds the queue closed and gets no reading.
                tracing::warn!(target: "doorbell", %error, "no thread to read console modes");
            }
            Mutex::new(tx)
        });
        queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send(Arc::clone(pane))
            .is_ok()
    }
}

/// Which process's console a pane's mode is read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The pane's own: its child, and when that started.
    Pane { pid: u32, start: u64 },
    /// The console the deck's wrapper gave the agent. `child` is the pane's
    /// own: the wrapper, or the `cmd.exe` that runs the wrapper's command line.
    Inside { child: u32, start: u64 },
}

/// How a console hands its program what is typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Input {
    /// Key by key, with nothing echoed.
    pub raw: bool,
    /// Escape sequences come through (`ENABLE_VIRTUAL_TERMINAL_INPUT`), so a
    /// bracketed paste arrives with its markers. Codex asks for it only on a
    /// console that answered its questions about pastes, and otherwise reads a
    /// paste as single keys (`codex-rs/tui/src/tui/windows_console.rs` at
    /// `rust-v0.178.0`). It clears the mode as it starts, so one a shell left
    /// on doesn't read as its own. So do 0.160.0, 0.164.0, 0.170.0 and 0.174.0,
    /// which never ask for it; 0.141.0 and 0.144.0 neither clear it nor ask.
    pub pastes: bool,
}

/// What one question found. `input` is `None` when there was no reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    /// Taken before the question was asked, so the mode was read after it.
    pub started: Instant,
    pub input: Option<Input>,
}

impl Reading {
    /// The reading as the doorbell's evidence, for an agent that must get a
    /// paste as one when `pastes`.
    pub fn evidence(self, pastes: bool) -> Result<(), &'static str> {
        match self.input {
            Some(input) if !input.raw => Err(ModeClause::Cooked.as_str()),
            Some(input) if pastes && !input.pastes => Err(ModeClause::PasteAsKeys.as_str()),
            Some(_) => Ok(()),
            None => Err(ModeClause::Unverified.as_str()),
        }
    }
}

/// One generation's pane, and its newest reading.
#[derive(Debug)]
pub struct Pane {
    reader: Reader,
    state: Arc<PaneState>,
}

#[derive(Debug)]
struct PaneState {
    generation: String,
    target: Target,
    readings: Mutex<Readings>,
}

#[derive(Debug, Default)]
struct Readings {
    newest: Option<Reading>,
    /// A question waits that has not been started: whatever asks meanwhile
    /// is served by it.
    queued: bool,
    /// Readings that failed in a row, and when the next may be tried.
    failed: u32,
    not_before: Option<Instant>,
}

impl Readings {
    /// Note what the question that started at `started` found.
    fn finish(&mut self, started: Instant, input: Option<Input>) {
        self.newest = Some(Reading { started, input });
        if input.is_some() {
            self.failed = 0;
            self.not_before = None;
        } else {
            let wait = BETWEEN_STEPS.saturating_mul(1 << self.failed.min(10));
            self.failed = self.failed.saturating_add(1);
            self.not_before = Some(Instant::now() + wait.min(MAX_BACKOFF));
        }
    }
}

impl PaneState {
    fn lock(&self) -> MutexGuard<'_, Readings> {
        self.readings.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Pane {
    pub fn new(reader: Reader, generation: String, target: Target) -> Self {
        Self {
            reader,
            state: Arc::new(PaneState {
                generation,
                target,
                readings: Mutex::default(),
            }),
        }
    }

    /// Have the mode read again, unless a question already waits or the
    /// readings have been failing and the next is not due.
    fn want(&self, readings: &mut Readings) {
        let due = readings.not_before.is_none_or(|at| Instant::now() >= at);
        if !readings.queued && due {
            readings.queued = self.reader.ask(&self.state);
            if !readings.queued {
                readings.finish(Instant::now(), None);
            }
        }
    }

    /// The evidence for one step, called again and again while the step
    /// waits: `None` until a reading that started after the first of those
    /// calls is in, and after [`ANSWER_WAIT`] an error. Does no I/O and never
    /// blocks.
    ///
    /// `step` is the caller's, one for each step and `None` at its start, so
    /// that two callers waiting for one pane do not move each other's start. A
    /// reading older than [`ANSWER_WAIT`] is for a step that was given up, and
    /// begins a new one.
    ///
    /// `pastes` as in [`Reading::evidence`].
    pub fn for_step(
        &self,
        step: &mut Option<Instant>,
        pastes: bool,
    ) -> Option<Result<(), &'static str>> {
        let mut readings = self.state.lock();
        let mut asked = *step.get_or_insert_with(Instant::now);
        if readings.newest.is_some_and(|reading| {
            reading.started >= asked
                && reading.input.is_some()
                && reading.started.elapsed() > ANSWER_WAIT
        }) {
            asked = *step.insert(Instant::now());
        }
        let evidence = match readings.newest {
            // One that failed counts too, once there is no time for another:
            // a helper that died with a closing pane costs a retry, not the
            // step.
            Some(reading) if reading.started >= asked && reading.input.is_some() => {
                reading.evidence(pastes)
            }
            _ if asked.elapsed() >= ANSWER_WAIT => Err(ModeClause::Unverified.as_str()),
            _ => {
                self.want(&mut readings);
                return None;
            }
        };
        *step = None;
        Some(evidence)
    }

    /// The newest reading's evidence, however old, and a new reading asked
    /// for when it is older than `every`. `None` before the first. `pastes` as
    /// in [`Reading::evidence`].
    pub fn newest(&self, every: Duration, pastes: bool) -> Option<Result<(), &'static str>> {
        let mut readings = self.state.lock();
        if readings
            .newest
            .is_none_or(|reading| reading.started.elapsed() >= every)
        {
            self.want(&mut readings);
        }
        readings.newest.map(|reading| reading.evidence(pastes))
    }
}

/// A helper the reader started, with the lines it answers read on a thread of
/// their own, so a wait for one can end.
struct Helper {
    requests: Box<dyn Write + Send>,
    answers: std::sync::mpsc::Receiver<String>,
    end: Box<dyn FnMut() + Send>,
    nonce: u64,
}

impl Drop for Helper {
    fn drop(&mut self) {
        (self.end)();
    }
}

/// The longest line a helper may answer with.
const MAX_LINE: u64 = 4096;

impl Helper {
    /// Start one and read its first line, by `deadline`.
    fn start(open: &Open, deadline: Instant) -> io::Result<Self> {
        let Link {
            requests,
            mut answers,
            end,
        } = open()?;
        let (tx, rx) = channel();
        std::thread::Builder::new()
            .name("console-mode-answers".into())
            .spawn(move || {
                loop {
                    let mut line = String::new();
                    let read = io::Read::take(&mut answers, MAX_LINE).read_line(&mut line);
                    if !matches!(read, Ok(n) if n > 0)
                        || !line.ends_with('\n')
                        || tx.send(line).is_err()
                    {
                        break;
                    }
                }
            })?;
        let helper = Self {
            requests,
            answers: rx,
            end,
            nonce: 0,
        };
        let hello: Hello = helper.line(deadline)?;
        if hello.format != FORMAT {
            return Err(io::Error::other(format!(
                "the helper speaks format {}, this daemon {FORMAT}",
                hello.format
            )));
        }
        Ok(helper)
    }

    fn line<T: serde::de::DeserializeOwned>(&self, deadline: Instant) -> io::Result<T> {
        let left = deadline.saturating_duration_since(Instant::now());
        let line = self
            .answers
            .recv_timeout(left)
            .map_err(|error| match error {
                RecvTimeoutError::Timeout => io::Error::from(io::ErrorKind::TimedOut),
                RecvTimeoutError::Disconnected => io::Error::from(io::ErrorKind::UnexpectedEof),
            })?;
        serde_json::from_str(&line).map_err(io::Error::other)
    }

    /// Ask one question. An error means the helper is not to be used again.
    fn ask(
        &mut self,
        generation: &str,
        (pid, start): (u32, u64),
        not: Option<u32>,
        deadline: Instant,
    ) -> io::Result<Option<Input>> {
        self.nonce += 1;
        let request = Request {
            nonce: self.nonce,
            generation: generation.to_string(),
            pid,
            start,
            not,
        };
        let mut line = serde_json::to_string(&request)?;
        line.push('\n');
        self.requests.write_all(line.as_bytes())?;
        self.requests.flush()?;
        let answer: Answer = self.line(deadline)?;
        if !answer.answers(&request) {
            return Err(io::Error::other("the helper answered another question"));
        }
        Ok(match answer {
            Answer {
                line: Some(line),
                echo: Some(echo),
                vt,
                error: None,
                ..
            } => Some(Input {
                raw: !line && !echo,
                pastes: vt == Some(true),
            }),
            answer => {
                tracing::debug!(
                    target: "doorbell",
                    agent_id = %generation,
                    error = ?answer.error,
                    "the helper read no input mode"
                );
                None
            }
        })
    }
}

/// Answer the question `pane` waits with, starting a helper if there is none
/// and giving it up if it fails.
fn read_one(open: &Open, helper: &mut Option<Helper>, pane: &PaneState) {
    // From here a new question is another one: this one has started.
    let started = {
        let mut readings = pane.lock();
        readings.queued = false;
        Instant::now()
    };
    let deadline = started + ANSWER_WAIT;
    let read = ask_one(open, helper, pane, deadline).unwrap_or_else(|error| {
        tracing::debug!(
            target: "doorbell",
            agent_id = %pane.generation,
            %error,
            "no reading of the console's input mode"
        );
        *helper = None;
        None
    });
    pane.lock().finish(started, read);
}

fn ask_one(
    open: &Open,
    helper: &mut Option<Helper>,
    pane: &PaneState,
    deadline: Instant,
) -> io::Result<Option<Input>> {
    let (process, not) = match pane.target {
        Target::Pane { pid, start } => ((pid, start), None),
        Target::Inside { child, start } => match inside(child, start) {
            Some((agent, wrapper)) => (agent, Some(wrapper)),
            None => return Ok(no_reading(pane, "no single process inside the wrapper")),
        },
    };
    // Held until the answer is in, so the pid names this process meanwhile.
    let held = crate::platform::proc::pin_process(process.0)?;
    if held.is_none() || crate::platform::proc::process_start_of(process.0) != Some(process.1) {
        return Ok(no_reading(pane, "the process to ask about is gone"));
    }
    let helper = match helper {
        Some(helper) => helper,
        None => helper.insert(Helper::start(open, deadline)?),
    };
    helper.ask(&pane.generation, process, not, deadline)
}

/// No reading, though nothing is wrong with the helper.
fn no_reading(pane: &PaneState, why: &'static str) -> Option<Input> {
    tracing::debug!(
        target: "doorbell",
        agent_id = %pane.generation,
        why,
        "no reading of the console's input mode"
    );
    None
}

/// The process the wrapper started, and the wrapper's pid, for a pane whose
/// child is `child`: the wrapper itself, or the `cmd.exe` that runs its
/// command line (`start_windows_command` in `agent_pty.rs`).
#[cfg(windows)]
fn inside(child: u32, start: u64) -> Option<((u32, u64), u32)> {
    let (wrapper, start) = if runs(child, "cmd") {
        the_one_child(child, start)?
    } else {
        (child, start)
    };
    Some((the_one_child(wrapper, start)?, wrapper))
}

#[cfg(not(windows))]
fn inside(_child: u32, _start: u64) -> Option<((u32, u64), u32)> {
    None
}

/// The one process `parent` started, if it has exactly one.
#[cfg(windows)]
fn the_one_child(parent: u32, start: u64) -> Option<(u32, u64)> {
    let children = crate::platform::proc::children_of(parent)?;
    // Asked after the listing, so the children are this parent's and not those
    // of a later process with its number.
    if crate::platform::proc::process_start_of(parent) != Some(start) {
        return None;
    }
    let mut children = children
        .into_iter()
        // The console's own host is a child of whoever made the console:
        // Windows' own, or the one the desktop app ships.
        .filter(|(pid, _)| {
            !["conhost", "OpenConsole"]
                .iter()
                .any(|host| runs(*pid, host))
        });
    children.next().filter(|_| children.next().is_none())
}

/// Whether process `pid` runs the program `name`, by its file name.
#[cfg(windows)]
fn runs(pid: u32, name: &str) -> bool {
    crate::platform::proc::executable_of(pid).is_some_and(|exe| {
        exe.file_stem()
            .is_some_and(|stem| stem.eq_ignore_ascii_case(name))
    })
}

#[cfg(test)]
#[path = "console_mode_tests.rs"]
mod tests;
