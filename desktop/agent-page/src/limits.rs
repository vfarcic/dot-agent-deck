//! How much a page may say, and how much memory it may take.

use std::time::{Duration, Instant};

/// The longest message taken from a page, in bytes. A longer one ends the page. On
/// WebKit it does not leave the page's process (`courier.js`); on Windows the engine
/// has copied it into the app by the time it can be refused.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// A page that sends more messages than this in one second is ended: without a
/// limit one grew the app's process past 1.5 GB in seconds.
pub const MAX_MESSAGES_A_SECOND: u32 = 100;

/// A page whose process takes more memory than this is ended. Twice what Mermaid,
/// D3 and Chart.js took together, each drawing something large: 728 MiB at the
/// peak on WebKitGTK (`docs/develop/agent-page.md`).
pub const MAX_PAGE_MEMORY: u64 = 1536 * 1024 * 1024;

/// How many pages may be open at once, one whose process is not gone yet included.
/// The app shows the one or the few that are in view.
pub const MAX_OPEN_PAGES: usize = 4;

/// How often a page may load something from the app, itself included.
pub(crate) const MAX_LOADS: u32 = 100;

/// What came from a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(windows, allow(dead_code))] // There is no courier there.
pub(crate) enum Said {
    /// A text of so many bytes.
    Text(usize),
    Other,
    /// `courier.js` kept back a text longer than [`MAX_MESSAGE_BYTES`].
    TooLong,
    /// `courier.js` kept back what was more than [`MAX_MESSAGES_A_SECOND`].
    Flood,
}

#[cfg_attr(windows, allow(dead_code))]
impl Said {
    /// What `courier.js` says in place of a text.
    pub(crate) const OTHER: u8 = 0;
    pub(crate) const TOO_LONG: u8 = 1;
    pub(crate) const FLOOD: u8 = 2;

    /// What is not a text, where that is a number.
    pub(crate) fn number(number: Option<f64>) -> Self {
        match number {
            Some(number) if number == f64::from(Self::TOO_LONG) => Self::TooLong,
            Some(number) if number == f64::from(Self::FLOOD) => Self::Flood,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Take,
    /// Something other than text, which the deck has no use for.
    Drop,
    TooLong,
    Flood,
}

pub(crate) struct Limiter {
    since: Instant,
    count: u32,
}

impl Limiter {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            since: now,
            count: 0,
        }
    }

    /// Every message counts, whatever is in it: the engine did the work already.
    pub(crate) fn take(&mut self, now: Instant, said: Said) -> Verdict {
        if now.duration_since(self.since) >= Duration::from_secs(1) {
            *self = Self::new(now);
        }
        self.count += 1;
        if self.count > MAX_MESSAGES_A_SECOND {
            return Verdict::Flood;
        }
        match said {
            Said::Text(bytes) if bytes <= MAX_MESSAGE_BYTES => Verdict::Take,
            Said::Text(_) | Said::TooLong => Verdict::TooLong,
            Said::Flood => Verdict::Flood,
            Said::Other => Verdict::Drop,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_may_send_so_many_messages_each_second() {
        let start = Instant::now();
        let mut limiter = Limiter::new(start);
        for second in 0..2 {
            let now = start + Duration::from_secs(second);
            for _ in 0..MAX_MESSAGES_A_SECOND {
                assert_eq!(limiter.take(now, Said::Text(1)), Verdict::Take);
            }
        }
        let now = start + Duration::from_millis(1999);
        assert_eq!(limiter.take(now, Said::Text(1)), Verdict::Flood);
    }

    #[test]
    fn a_long_message_is_refused() {
        let now = Instant::now();
        let mut limiter = Limiter::new(now);
        let longest = Said::Text(MAX_MESSAGE_BYTES);
        assert_eq!(limiter.take(now, longest), Verdict::Take);
        let longer = Said::Text(MAX_MESSAGE_BYTES + 1);
        assert_eq!(limiter.take(now, longer), Verdict::TooLong);
    }

    #[test]
    fn what_is_not_text_is_dropped_and_counted() {
        let now = Instant::now();
        let mut limiter = Limiter::new(now);
        for _ in 0..MAX_MESSAGES_A_SECOND {
            assert_eq!(limiter.take(now, Said::Other), Verdict::Drop);
        }
        assert_eq!(limiter.take(now, Said::Other), Verdict::Flood);
    }

    #[test]
    fn what_the_courier_kept_back_ends_the_page() {
        let now = Instant::now();
        for (number, verdict) in [
            (Some(1.0), Verdict::TooLong),
            (Some(2.0), Verdict::Flood),
            (Some(0.0), Verdict::Drop),
            (Some(1.5), Verdict::Drop),
            (None, Verdict::Drop),
        ] {
            let said = Said::number(number);
            assert_eq!(Limiter::new(now).take(now, said), verdict, "{number:?}");
        }
    }
}
