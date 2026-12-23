use std::{collections::VecDeque, io, time::Duration};

use mio::{unix::SourceFd, Events, Interest, Poll, Token};
use signal_hook_mio::v1_0::Signals;

#[cfg(feature = "event-stream")]
use crate::event::sys::Waker;
use crate::event::{
    source::EventSource, sys::unix::parse::parse_event, timeout::PollTimeout, Event, InternalEvent,
};
#[cfg(feature = "bracketed-paste")]
use crate::event::MAX_PASTE_BYTES;
use crate::terminal::sys::file_descriptor::{tty_fd, FileDesc};

// Tokens to identify file descriptor
const TTY_TOKEN: Token = Token(0);
const SIGNAL_TOKEN: Token = Token(1);
#[cfg(feature = "event-stream")]
const WAKE_TOKEN: Token = Token(2);

// I (@zrzka) wasn't able to read more than 1_022 bytes when testing
// reading on macOS/Linux -> we don't need bigger buffer and 1k of bytes
// is enough.
const TTY_BUFFER_SIZE: usize = 1_024;

// dot-agent-deck patch (see VENDORED.md): what opens and closes a bracketed
// paste.
#[cfg(feature = "bracketed-paste")]
const PASTE_START: &[u8] = b"\x1b[200~";
#[cfg(feature = "bracketed-paste")]
const PASTE_END: &[u8] = b"\x1b[201~";

pub(crate) struct UnixInternalEventSource {
    poll: Poll,
    events: Events,
    parser: Parser,
    tty_buffer: [u8; TTY_BUFFER_SIZE],
    tty_fd: FileDesc<'static>,
    signals: Signals,
    #[cfg(feature = "event-stream")]
    waker: Waker,
}

impl UnixInternalEventSource {
    pub fn new() -> io::Result<Self> {
        UnixInternalEventSource::from_file_descriptor(tty_fd()?)
    }

    pub(crate) fn from_file_descriptor(input_fd: FileDesc<'static>) -> io::Result<Self> {
        let poll = Poll::new()?;
        let registry = poll.registry();

        let tty_raw_fd = input_fd.raw_fd();
        let mut tty_ev = SourceFd(&tty_raw_fd);
        registry.register(&mut tty_ev, TTY_TOKEN, Interest::READABLE)?;

        let mut signals = Signals::new([signal_hook::consts::SIGWINCH])?;
        registry.register(&mut signals, SIGNAL_TOKEN, Interest::READABLE)?;

        #[cfg(feature = "event-stream")]
        let waker = Waker::new(registry, WAKE_TOKEN)?;

        Ok(UnixInternalEventSource {
            poll,
            events: Events::with_capacity(3),
            parser: Parser::default(),
            tty_buffer: [0u8; TTY_BUFFER_SIZE],
            tty_fd: input_fd,
            signals,
            #[cfg(feature = "event-stream")]
            waker,
        })
    }
}

impl EventSource for UnixInternalEventSource {
    fn try_read(&mut self, timeout: Option<Duration>) -> io::Result<Option<InternalEvent>> {
        if let Some(event) = self.parser.next() {
            return Ok(Some(event));
        }

        let timeout = PollTimeout::new(timeout);

        loop {
            // dot-agent-deck patch (see VENDORED.md): bytes an earlier read left
            // in the terminal raise no new edge, so ask for them. The kernel
            // keeps the answer, so no early return below can lose it. Polling
            // still comes first, without waiting, so the other tokens are
            // served while input keeps coming.
            let unread = unread_input(&self.tty_fd);
            let wait = if unread {
                Some(Duration::ZERO)
            } else {
                timeout.leftover()
            };
            if let Err(e) = self.poll.poll(&mut self.events, wait) {
                // Mio will throw an interrupted error in case of cursor position retrieval. We need to retry until it succeeds.
                // Previous versions of Mio (< 0.7) would automatically retry the poll call if it was interrupted (if EINTR was returned).
                // https://docs.rs/mio/0.7.0/mio/struct.Poll.html#notes
                if e.kind() == io::ErrorKind::Interrupted {
                    continue;
                } else {
                    return Err(e);
                }
            };

            if self.events.is_empty() && !unread {
                // No readiness events = timeout
                return Ok(None);
            }

            // dot-agent-deck patch (see VENDORED.md): handle EVERY token in the
            // batch before returning anything. Upstream returned from inside this
            // loop — on the first parsed key, and on a SIGWINCH — so a token
            // later in the same batch was never handled, and because mio's
            // readiness is edge-triggered it was not reported again: terminal
            // bytes stayed unread until the user typed something else. The
            // parser's queue holds the events in batch order; anything left in
            // it is returned by the next call before it polls.
            let mut deferred_err: Option<io::Error> = None;
            // Unread bytes the batch does not name are older than what it does.
            let named = self.events.iter().any(|x| x.token() == TTY_TOKEN);
            let left = (unread && !named).then_some(TTY_TOKEN);
            for token in left
                .into_iter()
                .chain(self.events.iter().map(|x| x.token()))
            {
                match token {
                    TTY_TOKEN => {
                        // One read that takes bytes, at most `TTY_BUFFER_SIZE`,
                        // whether or not they complete an event: what it leaves
                        // is found above, next time round. The terminal
                        // descriptor is blocking, so reading again here could
                        // wait for the user's next key.
                        loop {
                            match self.tty_fd.read(&mut self.tty_buffer) {
                                Ok(read_count) => {
                                    if read_count > 0 {
                                        self.parser.advance(
                                            &self.tty_buffer[..read_count],
                                            read_count == TTY_BUFFER_SIZE,
                                        );
                                        break;
                                    }
                                }
                                Err(e) => {
                                    // No more data to read at the moment. We will receive another event
                                    if e.kind() == io::ErrorKind::WouldBlock {
                                        break;
                                    }
                                    // once more data is available to read.
                                    else if e.kind() == io::ErrorKind::Interrupted {
                                        continue;
                                    }
                                }
                            };
                        }
                    }
                    SIGNAL_TOKEN => {
                        if self.signals.pending().next() == Some(signal_hook::consts::SIGWINCH) {
                            // TODO Should we remove tput?
                            //
                            // This can take a really long time, because terminal::size can
                            // launch new process (tput) and then it parses its output. It's
                            // not a really long time from the absolute time point of view, but
                            // it's a really long time from the mio, async-std/tokio executor, ...
                            // point of view.
                            match terminal_size() {
                                Ok(new_size) => self.parser.internal_events.push_back(
                                    InternalEvent::Event(Event::Resize(new_size.0, new_size.1)),
                                ),
                                Err(e) => deferred_err = deferred_err.or(Some(e)),
                            }
                        }
                    }
                    #[cfg(feature = "event-stream")]
                    WAKE_TOKEN => {
                        deferred_err = deferred_err.or(Some(std::io::Error::new(
                            std::io::ErrorKind::Interrupted,
                            "Poll operation was woken up by `Waker::wake`",
                        )));
                    }
                    _ => unreachable!("Synchronize Evented handle registration & token handling"),
                }
            }

            if let Some(e) = deferred_err {
                return Err(e);
            }
            if let Some(event) = self.parser.next() {
                return Ok(Some(event));
            }

            // Processing above can take some time, check if timeout expired
            if timeout.elapsed() {
                return Ok(None);
            }
        }
    }

    #[cfg(feature = "event-stream")]
    fn waker(&self) -> Waker {
        self.waker.clone()
    }
}

// dot-agent-deck patch (see VENDORED.md): whether the terminal holds bytes
// no read has taken yet. `FIONREAD` answers without blocking; when it fails,
// this says none, and those bytes wait for the next edge.
fn unread_input(fd: &FileDesc) -> bool {
    // SAFETY: `fd` owns or borrows the descriptor for the whole call.
    let fd = unsafe { rustix::fd::BorrowedFd::borrow_raw(fd.raw_fd()) };
    rustix::io::ioctl_fionread(fd).is_ok_and(|waiting| waiting > 0)
}

// dot-agent-deck patch (see VENDORED.md): the SIGWINCH arm measures the
// terminal through this, so the tests can give it a size or a failure.
#[cfg(not(test))]
fn terminal_size() -> io::Result<(u16, u16)> {
    crate::terminal::size()
}

#[cfg(test)]
thread_local! {
    static TEST_TERMINAL_SIZE: std::cell::Cell<Option<(u16, u16)>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn terminal_size() -> io::Result<(u16, u16)> {
    TEST_TERMINAL_SIZE
        .with(|size| size.get())
        .ok_or_else(|| io::Error::other("no terminal in this test"))
}

//
// Following `Parser` structure exists for two reasons:
//
//  * mimic anes Parser interface
//  * move the advancing, parsing, ... stuff out of the `try_read` method
//
#[derive(Debug)]
struct Parser {
    buffer: Vec<u8>,
    internal_events: VecDeque<InternalEvent>,
    // dot-agent-deck patch (see VENDORED.md): set while the rest of a dropped
    // paste is read past, to how many bytes of `PASTE_END` came last.
    #[cfg(feature = "bracketed-paste")]
    dropping_paste: Option<usize>,
}

impl Default for Parser {
    fn default() -> Self {
        Parser {
            // This buffer is used for -> 1 <- ANSI escape sequence. Are we
            // aware of any ANSI escape sequence that is bigger? Can we make
            // it smaller?
            //
            // Probably not worth spending more time on this as "there's a plan"
            // to use the anes crate parser.
            buffer: Vec::with_capacity(256),
            // TTY_BUFFER_SIZE is 1_024 bytes. How many ANSI escape sequences can
            // fit? What is an average sequence length? Let's guess here
            // and say that the average ANSI escape sequence length is 8 bytes. Thus
            // the buffer size should be 1024/8=128 to avoid additional allocations
            // when processing large amounts of data.
            //
            // There's no need to make it bigger, because when you look at the `try_read`
            // method implementation, all events are consumed before the next TTY_BUFFER
            // is processed -> events pushed.
            internal_events: VecDeque::with_capacity(128),
            #[cfg(feature = "bracketed-paste")]
            dropping_paste: None,
        }
    }
}

impl Parser {
    fn advance(&mut self, buffer: &[u8], more: bool) {
        for (idx, byte) in buffer.iter().enumerate() {
            let more = idx + 1 < buffer.len() || more;

            #[cfg(feature = "bracketed-paste")]
            if let Some(matched) = self.dropping_paste {
                let matched = paste_end_matched(matched, *byte);
                self.dropping_paste = (matched < PASTE_END.len()).then_some(matched);
                continue;
            }

            self.buffer.push(*byte);

            match parse_event(&self.buffer, more) {
                Ok(Some(ie)) => {
                    self.internal_events.push_back(ie);
                    self.buffer.clear();
                }
                Ok(None) => {
                    // Event can't be parsed, because we don't have enough bytes for
                    // the current sequence. Keep the buffer and process next bytes.
                    #[cfg(feature = "bracketed-paste")]
                    self.drop_oversized_paste();
                }
                Err(_) => {
                    // Event can't be parsed (not enough parameters, parameter is not a number, ...).
                    // Clear the buffer and continue with another sequence.
                    self.buffer.clear();
                }
            }
        }
    }

    /// Drop the unfinished paste in the buffer once its text is longer than
    /// [`MAX_PASTE_BYTES`], say so with one event, and read past what follows
    /// up to its end. The start of an end marker is not text yet.
    #[cfg(feature = "bracketed-paste")]
    fn drop_oversized_paste(&mut self) {
        let limit = PASTE_START.len() + MAX_PASTE_BYTES;
        if self.buffer.len() <= limit || !self.buffer.starts_with(PASTE_START) {
            return;
        }
        let tail = &self.buffer[self.buffer.len() - (PASTE_END.len() - 1)..];
        let matched = tail.iter().fold(0, |n, byte| paste_end_matched(n, *byte));
        if self.buffer.len() - matched <= limit {
            return;
        }
        self.buffer = Vec::with_capacity(256);
        self.dropping_paste = Some(matched);
        self.internal_events
            .push_back(InternalEvent::Event(Event::PasteDropped));
    }
}

/// How many bytes of [`PASTE_END`] have come once `byte` follows `matched` of
/// them. ESC is its first byte and no other, so a mismatch starts over.
#[cfg(feature = "bracketed-paste")]
fn paste_end_matched(matched: usize, byte: u8) -> usize {
    if PASTE_END.get(matched) == Some(&byte) {
        matched + 1
    } else {
        usize::from(byte == PASTE_END[0])
    }
}

impl Iterator for Parser {
    type Item = InternalEvent;

    fn next(&mut self) -> Option<Self::Item> {
        self.internal_events.pop_front()
    }
}

// dot-agent-deck patch (see VENDORED.md): the readiness-batch reproduction.
#[cfg(all(test, not(feature = "libc")))]
mod tests {
    use std::{
        io::Write,
        os::unix::net::UnixStream,
        thread::{self, JoinHandle},
        time::Duration,
    };

    use rustix::fd::OwnedFd;

    use super::{
        EventSource, Parser, UnixInternalEventSource, TEST_TERMINAL_SIZE, TTY_BUFFER_SIZE,
    };
    use crate::{
        event::{Event, InternalEvent, KeyCode, KeyEvent, KeyModifiers, MAX_PASTE_BYTES},
        terminal::sys::file_descriptor::FileDesc,
    };

    fn source() -> (UnixInternalEventSource, UnixStream) {
        // Blocking, like a real terminal: a read with nothing left to read
        // would hang the test rather than return `WouldBlock`.
        let (writer, reader) = UnixStream::pair().unwrap();
        let fd = FileDesc::Owned(OwnedFd::from(reader));
        (UnixInternalEventSource::from_file_descriptor(fd).unwrap(), writer)
    }

    /// Everything the source delivers, in order, until a read times out with
    /// nothing; an error is recorded by its message. Nothing more is written
    /// meanwhile, so whatever is left unread stays missing from the result.
    fn delivered(source: &mut UnixInternalEventSource) -> Vec<Result<InternalEvent, String>> {
        let mut seen = Vec::new();
        for _ in 0..16 {
            match source.try_read(Some(Duration::from_millis(200))) {
                Ok(Some(event)) => seen.push(Ok(event)),
                Ok(None) => return seen,
                Err(e) => seen.push(Err(e.to_string())),
            }
        }
        panic!("the source kept delivering: {seen:?}");
    }

    fn key(c: char) -> Result<InternalEvent, String> {
        Ok(InternalEvent::Event(Event::Key(KeyEvent::new(
            KeyCode::Char(c),
            KeyModifiers::NONE,
        ))))
    }

    fn resize() -> Result<InternalEvent, String> {
        Ok(InternalEvent::Event(Event::Resize(80, 24)))
    }

    /// More input than one read takes, all of it already waiting when the
    /// source reads, and nothing typed after it: upstream parsed the first
    /// read and stopped, and with edge-triggered readiness the rest stayed
    /// unread until the next keystroke. Only the keys are compared, because
    /// the SIGWINCH test beside this one reaches this source too.
    #[test]
    fn input_longer_than_one_read_is_delivered_whole_with_nothing_typed_after_it() {
        let typed: String = (0..TTY_BUFFER_SIZE + 45)
            .map(|i| char::from(b'a' + (i % 26) as u8))
            .collect();
        let (mut s, mut w) = source();
        w.write_all(typed.as_bytes()).unwrap();
        let mut keys = String::new();
        for _ in 0..typed.len() * 2 {
            match s.try_read(Some(Duration::from_millis(200))) {
                Ok(Some(InternalEvent::Event(Event::Key(KeyEvent {
                    code: KeyCode::Char(c),
                    ..
                })))) => keys.push(c),
                Ok(None) => break,
                Ok(Some(_)) | Err(_) => {}
            }
        }
        assert_eq!(keys.len(), typed.len(), "keys delivered of {}", typed.len());
        assert_eq!(keys, typed);
    }

    /// What [`keep_sending`] sends: far more than a socket holds unread, so
    /// the sender is still sending until the source has read most of it.
    const SENT: usize = 2 * 1024 * 1024;

    /// Input that keeps coming: `SENT` keys from another thread.
    fn keep_sending(mut w: UnixStream) -> JoinHandle<UnixStream> {
        thread::spawn(move || {
            // Fails when a test has seen enough and drops the source.
            let _ = w.write_all(&[b'x'; SENT]);
            w
        })
    }

    fn is_key(event: &InternalEvent) -> bool {
        matches!(event, InternalEvent::Event(Event::Key(_)))
    }

    /// Input that keeps coming must not hold back the events already read, nor
    /// pile up: one call takes one read's worth, and the calls after it get
    /// the rest, to the last key, with a zero timeout and nothing typed after.
    #[test]
    fn input_that_keeps_coming_is_delivered_one_read_at_a_time_and_whole() {
        let (mut s, w) = source();
        let sender = keep_sending(w);
        let mut keys = 0;
        while keys == 0 {
            let event = s.try_read(Some(Duration::from_millis(200)));
            keys += usize::from(matches!(event, Ok(Some(e)) if is_key(&e)));
        }
        let queued = s.parser.internal_events.len();
        assert!(queued < TTY_BUFFER_SIZE, "{queued} events queued at once");
        assert!(!sender.is_finished(), "the first key waited for the sender");

        while !sender.is_finished() {
            let event = s.try_read(Some(Duration::from_millis(200)));
            keys += usize::from(matches!(event, Ok(Some(e)) if is_key(&e)));
        }
        let _open = sender.join().unwrap();
        loop {
            match s.try_read(Some(Duration::ZERO)) {
                Ok(None) => break,
                event => keys += usize::from(matches!(event, Ok(Some(e)) if is_key(&e))),
            }
        }
        assert_eq!(keys, SENT);
    }

    /// A paste whose end has not come yet gives no event: the call must return
    /// at its timeout rather than block in a read, and the paste must arrive
    /// whole once its end does.
    #[test]
    fn an_unfinished_paste_does_not_hold_the_call_past_its_timeout() {
        let body = "x".repeat(TTY_BUFFER_SIZE * 2 + 100);
        let (mut s, mut w) = source();
        w.write_all(format!("\x1b[200~{body}").as_bytes()).unwrap();
        for _ in 0..4 {
            let event = s.try_read(Some(Duration::from_millis(50)));
            assert!(!matches!(event, Ok(Some(_))), "{event:?}");
        }
        w.write_all(b"\x1b[201~").unwrap();
        let paste = (0..16).find_map(|_| s.try_read(Some(Duration::from_millis(200))).ok()?);
        assert_eq!(paste, Some(InternalEvent::Event(Event::Paste(body))));
    }

    /// What the parser alone makes of `input`, given to it `size` bytes at a
    /// time, with the most bytes it kept between two reads.
    fn parsed(parser: &mut Parser, input: &[u8], size: usize) -> (Vec<InternalEvent>, usize) {
        let (mut events, mut held) = (Vec::new(), 0);
        for read in input.chunks(size) {
            parser.advance(read, false);
            events.extend(parser.by_ref());
            held = held.max(parser.buffer.capacity());
        }
        (events, held)
    }

    fn paste_dropped() -> InternalEvent {
        InternalEvent::Event(Event::PasteDropped)
    }

    /// A paste whose end never comes must not be kept without a limit: past
    /// the limit it is dropped once, what follows is neither kept nor turned
    /// into keys, and the memory it took is given back. Once the end does
    /// come, wherever a read splits it, keys and pastes work again.
    #[test]
    fn a_paste_longer_than_the_limit_is_dropped_whole_and_its_tail_is_never_keys() {
        let start = b"\x1b[200~";
        for size in [TTY_BUFFER_SIZE, 7] {
            let mut p = Parser::default();
            assert_eq!(parsed(&mut p, start, size).0, []);
            let (events, held) = parsed(&mut p, &vec![b'x'; MAX_PASTE_BYTES + 1], size);
            assert_eq!(events, [paste_dropped()], "in reads of {size}");
            assert!(held <= MAX_PASTE_BYTES * 2, "{held} bytes kept");
            // Unterminated still: more text, an Enter, a Ctrl+C, a new start
            // marker and an end cut short are all the dropped paste's.
            let (events, held) = parsed(
                &mut p,
                b"rm -rf\r\x03\x1b[A\x1b[200~\x1b[201\x1b\x1b[20x",
                size,
            );
            assert_eq!(events, []);
            assert!(held <= TTY_BUFFER_SIZE, "{held} bytes kept after the drop");
            let (events, _) = parsed(&mut p, &vec![b'y'; MAX_PASTE_BYTES * 2], size);
            assert_eq!(events, [], "a dropped paste is told once");
            // The end, one byte at a time, then a key and a paste.
            assert_eq!(parsed(&mut p, b"\x1b\x1b[201~", 1).0, []);
            let (events, _) = parsed(&mut p, b"a\x1b[200~ok\x1b[201~", size);
            assert_eq!(
                events,
                [
                    key('a').unwrap(),
                    InternalEvent::Event(Event::Paste("ok".into()))
                ],
                "in reads of {size}"
            );
        }
    }

    /// The limit is on the text: the longest paste allowed arrives whole, and
    /// one byte more does not arrive at all, whether or not its end came in
    /// the same read.
    #[test]
    fn the_longest_paste_allowed_arrives_whole() {
        for (len, dropped) in [(MAX_PASTE_BYTES, false), (MAX_PASTE_BYTES + 1, true)] {
            let body = "x".repeat(len);
            let mut p = Parser::default();
            let input = format!("\x1b[200~{body}\x1b[201~a");
            let (events, _) = parsed(&mut p, input.as_bytes(), TTY_BUFFER_SIZE);
            let first = if dropped {
                paste_dropped()
            } else {
                InternalEvent::Event(Event::Paste(body))
            };
            // Not `assert_eq!`: a failure would print megabytes.
            assert!(events == [first, key('a').unwrap()], "{len} bytes of text");
        }
    }

    /// Every case runs in one test, because a SIGWINCH reaches every live
    /// source in the process and would add a resize to a concurrent test's.
    #[test]
    fn a_sigwinch_and_input_in_one_batch_are_both_delivered_once_in_order() {
        let sigwinch = || signal_hook::low_level::raise(signal_hook::consts::SIGWINCH).unwrap();
        TEST_TERMINAL_SIZE.with(|size| size.set(Some((80, 24))));

        // SIGWINCH first: upstream returned for the signal and stranded the key.
        let (mut s, mut w) = source();
        sigwinch();
        w.write_all(b"a").unwrap();
        assert_eq!(delivered(&mut s), [resize(), key('a')]);

        // Input first: upstream returned the key and lost the SIGWINCH.
        let (mut s, mut w) = source();
        w.write_all(b"a").unwrap();
        sigwinch();
        assert_eq!(delivered(&mut s), [key('a'), resize()]);

        // SIGWINCH first, then a paste that takes several reads: the queued
        // resize must not end the reading before the paste is complete.
        let body = "x".repeat(TTY_BUFFER_SIZE * 2 + 100);
        let (mut s, mut w) = source();
        sigwinch();
        w.write_all(format!("\x1b[200~{body}\x1b[201~").as_bytes())
            .unwrap();
        let paste = Ok(InternalEvent::Event(Event::Paste(body)));
        assert_eq!(delivered(&mut s), [resize(), paste]);

        // A failed measurement is returned after the batch, and the key read
        // in the same batch is still delivered.
        TEST_TERMINAL_SIZE.with(|size| size.set(None));
        let (mut s, mut w) = source();
        w.write_all(b"a").unwrap();
        sigwinch();
        assert_eq!(
            delivered(&mut s),
            [Err("no terminal in this test".to_string()), key('a')]
        );

        // A failed measurement between two reads of one burst: the error is
        // returned, and what the first read left still arrives after it.
        let (mut s, mut w) = source();
        w.write_all(&[b'a'; TTY_BUFFER_SIZE + 45]).unwrap();
        assert_eq!(s.try_read(Some(Duration::ZERO)).unwrap(), key('a').ok());
        sigwinch();
        let (mut keys, mut errors) = (1, 0);
        loop {
            match s.try_read(Some(Duration::ZERO)) {
                Ok(Some(event)) => keys += usize::from(is_key(&event)),
                Ok(None) => break,
                Err(_) => errors += 1,
            }
        }
        assert_eq!((keys, errors), (TTY_BUFFER_SIZE + 45, 1));

        // A resize while input keeps coming: delivered after what was already
        // read and at most one read more, not once the input stops.
        TEST_TERMINAL_SIZE.with(|size| size.set(Some((80, 24))));
        let (mut s, w) = source();
        let sender = keep_sending(w);
        assert_eq!(
            s.try_read(Some(Duration::from_secs(5))).unwrap(),
            key('x').ok()
        );
        sigwinch();
        let mut before = 0;
        while s.try_read(Some(Duration::from_millis(200))).unwrap() != resize().ok() {
            before += 1;
        }
        assert!(before < TTY_BUFFER_SIZE * 2, "{before} keys came first");
        assert!(!sender.is_finished(), "the resize waited for the sender");
        drop(s);
        sender.join().unwrap();
    }
}
