use std::{collections::VecDeque, io, time::Duration};

use mio::{unix::SourceFd, Events, Interest, Poll, Token};
use signal_hook_mio::v1_0::Signals;

#[cfg(feature = "event-stream")]
use crate::event::sys::Waker;
use crate::event::{
    source::EventSource, sys::unix::parse::parse_event, timeout::PollTimeout, Event, InternalEvent,
};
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
            if let Err(e) = self.poll.poll(&mut self.events, timeout.leftover()) {
                // Mio will throw an interrupted error in case of cursor position retrieval. We need to retry until it succeeds.
                // Previous versions of Mio (< 0.7) would automatically retry the poll call if it was interrupted (if EINTR was returned).
                // https://docs.rs/mio/0.7.0/mio/struct.Poll.html#notes
                if e.kind() == io::ErrorKind::Interrupted {
                    continue;
                } else {
                    return Err(e);
                }
            };

            if self.events.is_empty() {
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
            for token in self.events.iter().map(|x| x.token()) {
                match token {
                    TTY_TOKEN => {
                        // Events an earlier token in this batch queued (a
                        // Resize) must not end the read below.
                        let queued_before = self.parser.internal_events.len();
                        loop {
                            match self.tty_fd.read(&mut self.tty_buffer) {
                                Ok(read_count) => {
                                    if read_count > 0 {
                                        self.parser.advance(
                                            &self.tty_buffer[..read_count],
                                            read_count == TTY_BUFFER_SIZE,
                                        );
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

                            // Stop where upstream returned, once these reads
                            // have parsed an event, unless the terminal still
                            // holds bytes: a read stops at the buffer's size,
                            // and what it left behind raises no new edge, so it
                            // would wait for the user's next key. The terminal
                            // descriptor is blocking, so reading on until
                            // `WouldBlock` would wait for that key too; asking
                            // how much is waiting does not. Stopping before an
                            // event, say halfway through a paste longer than the
                            // buffer, would strand the rest the same way.
                            if self.parser.internal_events.len() > queued_before
                                && !unread_input(&self.tty_fd)
                            {
                                break;
                            }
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
// this says none, and the read loop stops where upstream did.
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
        }
    }
}

impl Parser {
    fn advance(&mut self, buffer: &[u8], more: bool) {
        for (idx, byte) in buffer.iter().enumerate() {
            let more = idx + 1 < buffer.len() || more;

            self.buffer.push(*byte);

            match parse_event(&self.buffer, more) {
                Ok(Some(ie)) => {
                    self.internal_events.push_back(ie);
                    self.buffer.clear();
                }
                Ok(None) => {
                    // Event can't be parsed, because we don't have enough bytes for
                    // the current sequence. Keep the buffer and process next bytes.
                }
                Err(_) => {
                    // Event can't be parsed (not enough parameters, parameter is not a number, ...).
                    // Clear the buffer and continue with another sequence.
                    self.buffer.clear();
                }
            }
        }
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
    use std::{io::Write, os::unix::net::UnixStream, time::Duration};

    use rustix::fd::OwnedFd;

    use super::{EventSource, UnixInternalEventSource, TEST_TERMINAL_SIZE, TTY_BUFFER_SIZE};
    use crate::{
        event::{Event, InternalEvent, KeyCode, KeyEvent, KeyModifiers},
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
    }
}
