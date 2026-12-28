//! Terminal events for the TUI's event loop, with a Windows paste put back
//! together (PRD #2828).
//!
//! On Linux and macOS this is crossterm's `poll` and `read`, unchanged: the
//! terminal marks a paste and crossterm reports it as [`Event::Paste`].
//!
//! A Windows console marks nothing for a program that reads keys. It turns a
//! paste into one key press and release per character, so every pasted line
//! break arrives as Enter and submits the line before it. There a thread reads
//! the events as they arrive and notes when, and [`pasted_text`] decides
//! whether a burst of them is a paste. The thread is what makes the times mean
//! something: while the event loop draws or waits for the daemon, typed keys
//! queue up, and read afterwards they would all look simultaneous.
//!
//! One paste does come marked: the old console's, in an ssh session to a deck
//! on Windows. The console marks it for `ssh`, and the marks arrive here as
//! key events, one per character ([`gather::Marks`]).
//!
//! Asking the console for its virtual-terminal input instead, where a newer
//! terminal does send paste markers, was rejected: crossterm's Windows reader
//! understands key records only, so the deck would need its own decoder for
//! every key and mouse report, Shift+Enter would be lost where the terminal
//! does not use win32 input mode, and a paste into the old console would still
//! need its line breaks and marks put together from key records.

#[cfg(not(windows))]
pub use crossterm::event::{poll, read};
#[cfg(windows)]
pub use reader::{poll, read};

/// Take what was typed but not yet handled off the queue, for a caller that
/// throws it away: first the events ready to be read, then the keys held back
/// to see whether they are a paste.
pub fn take_pending() -> std::io::Result<Vec<crossterm::event::Event>> {
    #[cfg(windows)]
    let mut pending = reader::take_arrived();
    #[cfg(not(windows))]
    let mut pending = Vec::new();
    while poll(std::time::Duration::ZERO)? {
        pending.push(read()?);
    }
    Ok(pending)
}

/// Read events for [`poll`] and [`read`] until the answer is dropped. Does
/// nothing where crossterm reports a paste itself.
#[must_use = "dropping it stops the reading"]
pub fn start() -> Reading {
    #[cfg(windows)]
    reader::start();
    Reading
}

/// See [`start`].
pub struct Reading;

impl Drop for Reading {
    fn drop(&mut self) {
        #[cfg(windows)]
        reader::stop();
    }
}

#[cfg(any(windows, test))]
mod gather {
    use std::collections::VecDeque;
    use std::time::{Duration, Instant};

    use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind};

    /// The longest pause inside a burst that is not known to be a paste yet.
    /// Also how long a typed key waits before it is handled.
    const KEY_GAP: Duration = Duration::from_millis(5);

    /// The longest pause inside a paste, which can arrive in several batches.
    const PASTE_GAP: Duration = Duration::from_millis(50);

    /// How long after a paste its rest is still likely, on a machine that
    /// stood still in the middle of it. Until then keys are held for
    /// [`PASTE_GAP`] instead of [`KEY_GAP`], so that a line break of the rest
    /// meets the text behind it. An Enter pressed after a paste waits that
    /// much longer.
    const AFTER_PASTE: Duration = Duration::from_secs(1);

    /// The time the reader tells a [`Gatherer`]: it passes only while the
    /// reader waits for an event. Whatever keeps the reader from waiting is no
    /// pause of the console's, whose next event may be there already.
    pub struct WaitClock(Instant);

    impl WaitClock {
        pub fn new() -> Self {
            Self(Instant::now())
        }

        pub fn now(&self) -> Instant {
            self.0
        }

        /// `event` ended a wait of at most `wait` that took `took`. A reader
        /// that wakes late sees more time pass than the wait had: the event
        /// came before that was over.
        ///
        /// So a key never uses the wait up. Anything else does, since it says
        /// nothing about the keys: a mouse that moves would otherwise stop the
        /// clock, and keys typed meanwhile would be held and join one burst.
        pub fn event(&mut self, event: &Event, wait: Duration, took: Duration) -> Instant {
            let longest = match event {
                Event::Key(_) => wait.saturating_sub(SETTLE_SLACK),
                _ => wait,
            };
            self.0 += took.min(longest);
            self.0
        }

        /// No event came in `wait`.
        pub fn silence(&mut self, wait: Duration) -> Instant {
            self.0 += wait;
            self.0
        }
    }

    /// Added to a gap before it is judged over.
    const SETTLE_SLACK: Duration = Duration::from_millis(1);

    /// The fewest keys that make a paste when the keyboard is local: more than
    /// two keys within [`KEY_GAP`] of each other is faster than hands are.
    pub const LOCAL_PASTE_KEYS: usize = 3;

    /// The same over ssh, where one delayed packet can bring several typed
    /// keys at once: more than a second of fast typing.
    pub const REMOTE_PASTE_KEYS: usize = 20;

    /// The fewest keys that make a paste of one line and an Enter after it: a
    /// short command, typed while the machine or the terminal stood still, is
    /// delivered just so.
    const PASTED_LINE_KEYS: usize = 10;

    /// The text a key press stands for in a paste, or `None` for a key that
    /// types nothing (an arrow, a shortcut, Shift+Enter).
    fn pasted_char(key: &KeyEvent) -> Option<char> {
        let chord = key.modifiers & (KeyModifiers::CONTROL | KeyModifiers::ALT);
        match key.code {
            KeyCode::Char(c) if chord.is_empty() => Some(c),
            // How a pseudoconsole spells a line feed.
            KeyCode::Char('j') if chord == KeyModifiers::CONTROL => Some('\n'),
            // How the old console spells one that no `\r` precedes: the key
            // the keyboard layout has for it.
            KeyCode::Enter if key.modifiers == KeyModifiers::CONTROL => Some('\r'),
            // A terminal that marks its pastes sends `\r` for a line break too.
            KeyCode::Enter if key.modifiers.is_empty() => Some('\r'),
            KeyCode::Tab if key.modifiers.is_empty() => Some('\t'),
            _ => None,
        }
    }

    /// The decision: the text of `burst` when it is a paste, `None` when a
    /// person typed it.
    ///
    /// `burst` is a run of keys that followed each other without a pause a
    /// hand would make. It is a paste when it has at least `min_keys` of them,
    /// is more than line breaks, holds no key down ([`holds_a_key`]), and does
    /// not overlap its keys the way fast typing does: a console releases each
    /// pasted character before it presses the next. One stray release is
    /// allowed, that of the key that asked for the paste.
    ///
    /// **Which mistake is risked.** Keys typed while the machine stood still
    /// and each released before the next are the same events as a paste, so no
    /// rule tells `ls` and Enter from a pasted `ls` line for certain. Taken for
    /// typing, a paste presses Enter; taken for a paste, a typed command waits
    /// in the box for another Enter. A short burst with a line break only at
    /// its end is taken for typing: if it was a paste, what it sends is the
    /// whole line. A line break with more behind it would send half of it, so
    /// such a burst is a paste however short.
    pub fn pasted_text(burst: &[Event], min_keys: usize) -> Option<String> {
        let says_something = |c| !matches!(c, '\r' | '\n');
        pasted_keys(burst, min_keys, min_keys.max(PASTED_LINE_KEYS))
            .filter(|text| text.contains(says_something))
    }

    /// [`pasted_text`], with `min_line_keys` for one line and an Enter after
    /// it, or for line breaks alone.
    fn pasted_keys(burst: &[Event], min_keys: usize, min_line_keys: usize) -> Option<String> {
        let mut text = String::new();
        let mut keys = 0;
        let mut stray_releases = 0;
        let mut pressed = None;
        for event in burst {
            let Event::Key(key) = event else { continue };
            if key.kind == KeyEventKind::Release {
                stray_releases += usize::from(pressed != Some(key.code));
                pressed = None;
            } else {
                text.push(pasted_char(key)?);
                keys += 1;
                pressed = Some(key.code);
            }
        }
        let line_break = |c| matches!(c, '\r' | '\n');
        let line = text.trim_end_matches(line_break);
        let one_line = line.len() < text.len() && !line.contains(line_break);
        let enough = if one_line { min_line_keys } else { min_keys };
        (keys >= enough && stray_releases <= 1 && !holds_a_key(burst)).then_some(text)
    }

    /// Whether a key was held down: pressed again and again with no release
    /// between.
    ///
    /// A console delivers one kind of pasted character without a release too,
    /// one the keyboard layout lacks, and those can be doubled (`ll` with a
    /// Russian layout). So the run counts only when the key is let go after it,
    /// is Enter or Tab, which every layout has, or is the whole burst.
    fn holds_a_key(burst: &[Event]) -> bool {
        let mut last = None;
        let mut repeats = false;
        let mut only_one = true;
        for event in burst {
            let Event::Key(key) = event else { continue };
            if key.kind == KeyEventKind::Release {
                if repeats && last == Some(key.code) {
                    return true;
                }
                (last, repeats, only_one) = (None, false, false);
            } else if last == Some(key.code) {
                if !matches!(key.code, KeyCode::Char(_)) {
                    return true;
                }
                repeats = true;
            } else {
                only_one &= last.is_none();
                (last, repeats) = (Some(key.code), false);
            }
        }
        repeats && only_one
    }

    /// The escape character a mark begins with. The Escape key is
    /// [`KeyCode::Esc`]; this is a character no key was pressed for.
    const MARK_ESCAPE: KeyCode = KeyCode::Char('\u{1b}');
    const PASTE_START: &str = "[200~";
    const PASTE_END: &str = "[201~";

    /// The longest pause inside a mark or a marked paste. Its characters come
    /// over the network one by one, and what arrives after this is read as
    /// typed, so its line breaks would submit. Waiting costs a person nothing
    /// unless the end mark is lost.
    const MARKED_GAP: Duration = Duration::from_secs(5);

    /// The longest a marked paste stays open however its keys keep coming:
    /// with its end mark lost, it would take in what a person types for as
    /// long as they type. A paste that takes longer is cut short here although it
    /// still flows: its rest goes through the rules for keys, so a line break
    /// of it that arrives slowly can be read as typed and submit.
    const MARKED_MAX: Duration = Duration::from_secs(30);

    /// How long the rest of a paste that was cut short is still expected. Until
    /// then fewer keys make a paste, so a typed line and its Enter that arrive
    /// together can wait for another Enter.
    const REST_MAX: Duration = Duration::from_secs(60);

    /// The marks a terminal puts around a paste, where they arrive as key
    /// events.
    #[derive(Default)]
    pub struct Marks {
        /// The events since a mark's escape character, while they can still
        /// become a mark.
        begun: Option<Vec<Event>>,
        /// The text since the start mark.
        text: Option<String>,
        /// When the last of either arrived.
        last: Option<Instant>,
        /// When the start mark arrived.
        opened: Option<Instant>,
        /// When a paste was handed on without its end mark. Cleared by the
        /// next mark, and after [`REST_MAX`].
        cut_short: Option<Instant>,
    }

    impl Marks {
        fn is_active(&self) -> bool {
            self.begun.is_some() || self.text.is_some()
        }

        /// When what is open is given up: its mark or its text stopped coming,
        /// or it has been open too long. A mark being read is waited for even
        /// then, so that no part of it is taken for text.
        fn given_up_after(&self) -> Option<Instant> {
            if !self.is_active() {
                return None;
            }
            let quiet = self.last? + MARKED_GAP;
            match self.opened {
                Some(opened) if self.begun.is_none() => Some(quiet.min(opened + MARKED_MAX)),
                _ => Some(quiet),
            }
        }
    }

    /// Groups arriving events into bursts and hands them on in order, a paste
    /// as one [`Event::Paste`].
    pub struct Gatherer {
        min_keys: usize,
        held: Vec<Event>,
        /// When the last key in `held` was pressed.
        last: Option<Instant>,
        /// [`pasted_text`]'s answer for `held`, once asked.
        paste: Option<bool>,
        /// When the last key of a paste handed on without marks was pressed.
        pasted: Option<Instant>,
        /// `held` was a paste when a key that types nothing arrived in it.
        drops_controls: bool,
        marks: Marks,
        ready: VecDeque<Event>,
    }

    impl Gatherer {
        pub fn new(min_keys: usize) -> Self {
            Self {
                min_keys,
                held: Vec::new(),
                last: None,
                paste: None,
                pasted: None,
                drops_controls: false,
                marks: Marks::default(),
                ready: VecDeque::new(),
            }
        }

        /// `event` arrived at `at`.
        pub fn push(&mut self, event: Event, at: Instant) {
            self.settle(at);
            match &event {
                Event::Key(key) if key.code == MARK_ESCAPE => {
                    if key.kind != KeyEventKind::Release {
                        // The keys held stay held: before an end mark they
                        // are the end of a paste.
                        self.give_up_mark(at);
                        self.marks.begun = Some(Vec::new());
                        self.marks.last = Some(at);
                    }
                }
                Event::Key(_) if self.marks.begun.is_some() => self.push_to_mark(event, at),
                _ => self.push_unmarked(event, at),
            }
        }

        /// `event`, a key's, follows a mark's escape character.
        fn push_to_mark(&mut self, event: Event, at: Instant) {
            let Some(begun) = &mut self.marks.begun else {
                return;
            };
            begun.push(event);
            self.marks.last = Some(at);
            let so_far: Option<String> = begun
                .iter()
                .filter_map(|event| match event {
                    Event::Key(key) if key.kind != KeyEventKind::Release => Some(pasted_char(key)),
                    _ => None,
                })
                .collect();
            match so_far.as_deref() {
                Some(PASTE_START) => {
                    self.release_held();
                    self.marks.begun = None;
                    self.marks.cut_short = None;
                    // One still open lost its end mark: it is a paste of its
                    // own, and does not use up this one's time.
                    self.end_marked_paste();
                    self.marks.last = Some(at);
                    self.marks.opened = Some(at);
                    self.marks.text = Some(String::new());
                }
                Some(PASTE_END) => {
                    self.marks.begun = None;
                    self.marks.cut_short = None;
                    if self.marks.text.is_none() {
                        self.marks.text = Some(self.take_held_as_text());
                    }
                    self.end_marked_paste();
                }
                Some(part) if PASTE_START.starts_with(part) || PASTE_END.starts_with(part) => {}
                _ => self.give_up_mark(at),
            }
        }

        /// What followed the escape character is no mark: handle it as if that
        /// character had not been there.
        fn give_up_mark(&mut self, at: Instant) {
            let Some(begun) = self.marks.begun.take() else {
                return;
            };
            self.release_held();
            for event in begun {
                self.push_unmarked(event, at);
            }
        }

        /// The text of the keys held, which an end mark follows: the end of a
        /// paste, whatever [`pasted_text`] makes of them.
        fn take_held_as_text(&mut self) -> String {
            let text = self
                .held
                .iter()
                .filter_map(|event| match event {
                    Event::Key(key) if key.kind != KeyEventKind::Release => pasted_char(key),
                    _ => None,
                })
                .collect();
            self.forget_held();
            text
        }

        fn end_marked_paste(&mut self) {
            self.marks.last = None;
            self.marks.opened = None;
            if let Some(text) = self.marks.text.take()
                && !text.is_empty()
            {
                self.ready.push_back(Event::Paste(text));
            }
        }

        fn push_unmarked(&mut self, event: Event, at: Instant) {
            if let Some(text) = &mut self.marks.text
                && let Event::Key(key) = &event
            {
                // A key that types nothing is a control character of the text,
                // dropped as in [`Self::is_inside_a_paste`].
                if key.kind != KeyEventKind::Release {
                    text.extend(pasted_char(key));
                }
                self.marks.last = Some(at);
                return;
            }
            match &event {
                Event::Key(key) if key.kind == KeyEventKind::Release => {
                    if self.held.is_empty() || pasted_char(key).is_none() {
                        self.ready.push_back(event);
                    } else {
                        self.held.push(event);
                        self.paste = None;
                    }
                }
                Event::Key(key) if pasted_char(key).is_some() => {
                    self.held.push(event);
                    self.last = Some(at);
                    self.paste = None;
                }
                // These can arrive in the middle of a paste and act on nothing
                // that was typed, so they neither end a burst nor wait for it.
                Event::FocusGained | Event::FocusLost | Event::Resize(..) => {
                    self.ready.push_back(event);
                }
                Event::Mouse(mouse) if mouse.kind == MouseEventKind::Moved => {
                    self.ready.push_back(event);
                }
                Event::Key(_) if self.is_inside_a_paste(at) => self.last = Some(at),
                _ => {
                    self.release_held();
                    self.ready.push_back(event);
                }
            }
        }

        /// Whether a key that types nothing, arriving at `at`, is a control
        /// character of the paste being held. Such a key is dropped: text
        /// copied from anywhere must not press Escape or a shortcut.
        ///
        /// Which control characters the terminals pass on has not been
        /// measured. This is the one place that decides what becomes of them.
        fn is_inside_a_paste(&mut self, at: Instant) -> bool {
            let close = |last| at.saturating_duration_since(last) <= KEY_GAP;
            self.drops_controls =
                self.last.is_some_and(close) && (self.drops_controls || self.held_text().is_some());
            self.drops_controls
        }

        /// End the burst being held when nothing has joined it for long enough.
        pub fn settle(&mut self, now: Instant) {
            if self.marks.given_up_after().is_some_and(|due| now > due) {
                // The rest is late or lost. What is here goes on as a paste, so
                // that no line of it is submitted.
                self.give_up_mark(now);
                if self.marks.text.is_some() {
                    self.marks.cut_short = Some(now);
                }
                self.end_marked_paste();
            }
            let over = |cut| now.saturating_duration_since(cut) > REST_MAX;
            if self.marks.cut_short.is_some_and(over) {
                self.marks.cut_short = None;
            }
            if self.marks.begun.is_some() {
                return;
            }
            let Some(last) = self.last else { return };
            let quiet = now.saturating_duration_since(last);
            if quiet <= self.key_gap(last) {
                return;
            }
            let paste = self.paste.unwrap_or_else(|| self.held_text().is_some());
            self.paste = Some(paste);
            if !paste || quiet > PASTE_GAP {
                self.release_held();
            }
        }

        /// How long the burst whose last key was pressed at `last` waits for
        /// more before it is judged.
        fn key_gap(&self, last: Instant) -> Duration {
            let after = |pasted| last.saturating_duration_since(pasted) <= AFTER_PASTE;
            if self.pasted.is_some_and(after) {
                PASTE_GAP
            } else {
                KEY_GAP
            }
        }

        /// The text of the keys held, when they are a paste. While the rest of
        /// a paste that was cut short is expected, as few keys make one as at
        /// a local keyboard, one line and its Enter or line breaks alone
        /// included: they would submit the part already handed on.
        fn held_text(&self) -> Option<String> {
            if self.marks.cut_short.is_some() {
                pasted_keys(&self.held, LOCAL_PASTE_KEYS, LOCAL_PASTE_KEYS)
            } else {
                pasted_text(&self.held, self.min_keys)
            }
        }

        fn release_held(&mut self) {
            match self.held_text() {
                Some(text) => {
                    self.pasted = self.last;
                    self.ready.push_back(Event::Paste(text));
                }
                None => self.ready.extend(self.held.drain(..)),
            }
            self.forget_held();
        }

        fn forget_held(&mut self) {
            self.held.clear();
            self.last = None;
            self.paste = None;
            self.drops_controls = false;
        }

        /// How long after `now` [`Self::settle`] has something to decide.
        pub fn settles_in(&self, now: Instant) -> Option<Duration> {
            if let Some(due) = self.marks.given_up_after() {
                let due = due + SETTLE_SLACK;
                return Some(due.saturating_duration_since(now));
            }
            let last = self.last?;
            let gap = match self.paste {
                Some(true) => PASTE_GAP,
                _ => self.key_gap(last),
            };
            let due = last + gap + SETTLE_SLACK;
            Some(due.saturating_duration_since(now))
        }

        pub fn is_ready(&self) -> bool {
            !self.ready.is_empty()
        }

        pub fn next(&mut self) -> Option<Event> {
            self.ready.pop_front()
        }

        /// Forget the keys being held back, and answer them. A marked paste
        /// stays open, so that the rest of it does not arrive as keys.
        pub fn discard_held(&mut self) -> Vec<Event> {
            if let Some(text) = &mut self.marks.text {
                text.clear();
            }
            let held = std::mem::take(&mut self.held);
            self.forget_held();
            held
        }
    }
}

#[cfg(windows)]
mod reader {
    use std::io;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use crossterm::event::{self, Event};

    use super::gather::{Gatherer, LOCAL_PASTE_KEYS, REMOTE_PASTE_KEYS, WaitClock};

    /// How soon the reading thread notices that it is to stop.
    const STOP_CHECK: Duration = Duration::from_millis(50);

    struct Arrivals {
        gatherer: Gatherer,
        failed: Option<io::Error>,
    }

    impl Arrivals {
        /// Nothing came until `now`.
        fn settle(&mut self, now: Instant, arrived: &Condvar) {
            self.gatherer.settle(now);
            if self.gatherer.is_ready() {
                arrived.notify_all();
            }
        }
    }

    struct Shared {
        arrivals: Mutex<Arrivals>,
        arrived: Condvar,
        stop: AtomicBool,
    }

    impl Shared {
        fn lock(&self) -> MutexGuard<'_, Arrivals> {
            self.arrivals.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    static READER: Mutex<Option<(Arc<Shared>, JoinHandle<()>)>> = Mutex::new(None);

    fn reader() -> MutexGuard<'static, Option<(Arc<Shared>, JoinHandle<()>)>> {
        READER.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn shared() -> Option<Arc<Shared>> {
        reader().as_ref().map(|(shared, _)| Arc::clone(shared))
    }

    pub fn start() {
        let mut reader = reader();
        if reader.is_some() {
            return;
        }
        let min_keys = match std::env::var_os("SSH_CONNECTION") {
            Some(_) => REMOTE_PASTE_KEYS,
            None => LOCAL_PASTE_KEYS,
        };
        let shared = Arc::new(Shared {
            arrivals: Mutex::new(Arrivals {
                gatherer: Gatherer::new(min_keys),
                failed: None,
            }),
            arrived: Condvar::new(),
            stop: AtomicBool::new(false),
        });
        let reading = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("terminal-input".into())
            .spawn(move || read_until_stopped(&reading));
        match thread {
            Ok(thread) => *reader = Some((shared, thread)),
            // `poll` and `read` then ask crossterm themselves: a paste is
            // keys again, but the deck works.
            Err(e) => tracing::warn!("no thread for terminal input: {e}"),
        }
    }

    pub fn stop() {
        let running = reader().take();
        if let Some((shared, thread)) = running {
            shared.stop.store(true, Ordering::SeqCst);
            let _ = thread.join();
        }
    }

    /// Read events and decide when a burst is over.
    ///
    /// That is decided here and not by [`poll`], and by a wait that found no
    /// event rather than by the time of day ([`WaitClock`]): on a machine
    /// that stands still this thread can run late while keys wait in the
    /// console, and the time alone would call that silence. The rest of a
    /// large paste could then arrive as typed keys, and a line break alone
    /// among them would submit (PRD #2828).
    fn read_until_stopped(shared: &Shared) {
        let mut clock = WaitClock::new();
        while !shared.stop.load(Ordering::SeqCst) {
            let wait = shared
                .lock()
                .gatherer
                .settles_in(clock.now())
                .map_or(STOP_CHECK, |due| due.min(STOP_CHECK));
            let began = Instant::now();
            let waited = event::poll(wait);
            let took = began.elapsed();
            let event = match waited {
                Ok(false) => {
                    let now = clock.silence(wait);
                    shared.lock().settle(now, &shared.arrived);
                    continue;
                }
                Ok(true) => event::read(),
                Err(e) => Err(e),
            };
            let mut arrivals = shared.lock();
            match event {
                Ok(event) => {
                    let at = clock.event(&event, wait, took);
                    arrivals.gatherer.push(event, at);
                    if arrivals.gatherer.is_ready() {
                        shared.arrived.notify_all();
                    }
                }
                Err(e) => {
                    arrivals.failed = Some(e);
                    shared.arrived.notify_all();
                    return;
                }
            }
        }
    }

    /// As [`crossterm::event::poll`], for the events [`read`] hands out.
    pub fn poll(timeout: Duration) -> io::Result<bool> {
        let Some(shared) = shared() else {
            return event::poll(timeout);
        };
        let end = Instant::now() + timeout;
        let mut arrivals = shared.lock();
        loop {
            if arrivals.gatherer.is_ready() {
                return Ok(true);
            }
            if let Some(failed) = &arrivals.failed {
                // Kept, so that every later call fails too.
                return Err(io::Error::new(failed.kind(), failed.to_string()));
            }
            let now = Instant::now();
            if now >= end {
                return Ok(false);
            }
            arrivals = shared
                .arrived
                .wait_timeout(arrivals, end - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// The next event, waiting for one when there is none.
    pub fn read() -> io::Result<Event> {
        loop {
            let Some(shared) = shared() else {
                return event::read();
            };
            if let Some(event) = shared.lock().gatherer.next() {
                return Ok(event);
            }
            poll(Duration::from_secs(1))?;
        }
    }

    /// The events ready to be read, then the keys held back, all taken at once
    /// so that none moves from the one to the other in between.
    pub fn take_arrived() -> Vec<Event> {
        let Some(shared) = shared() else {
            return Vec::new();
        };
        let mut arrivals = shared.lock();
        let mut arrived = Vec::new();
        while let Some(event) = arrivals.gatherer.next() {
            arrived.push(event);
        }
        arrived.extend(arrivals.gatherer.discard_held());
        arrived
    }
}

#[cfg(test)]
#[path = "terminal_input_tests.rs"]
mod tests;
