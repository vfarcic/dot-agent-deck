//! How much a page may say, and how much memory it may take.

use std::time::{Duration, Instant};

/// The longest message taken from a page, in bytes. A longer one ends the page:
/// the engine has already copied it into the app by the time it can be refused.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// A page that sends more messages than this in one second is ended: without a
/// limit one grew the app's process past 1.5 GB in seconds.
pub const MAX_MESSAGES_A_SECOND: u32 = 100;

/// A page whose process takes more memory than this is ended. Twice what Mermaid,
/// D3 and Chart.js took together, each drawing something large: 728 MiB at the
/// peak on WebKitGTK (`docs/develop/agent-page.md`).
pub const MAX_PAGE_MEMORY: u64 = 1536 * 1024 * 1024;

/// How many pages may be open at once. The app shows the one or the few that are
/// in view, and each may take [`MAX_PAGE_MEMORY`], so 6 GiB together.
pub const MAX_OPEN_PAGES: usize = 4;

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
    pub(crate) fn take(&mut self, now: Instant, text: Option<usize>) -> Verdict {
        if now.duration_since(self.since) >= Duration::from_secs(1) {
            *self = Self::new(now);
        }
        self.count += 1;
        if self.count > MAX_MESSAGES_A_SECOND {
            return Verdict::Flood;
        }
        match text {
            None => Verdict::Drop,
            Some(bytes) if bytes > MAX_MESSAGE_BYTES => Verdict::TooLong,
            Some(_) => Verdict::Take,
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
                assert_eq!(limiter.take(now, Some(1)), Verdict::Take);
            }
        }
        let now = start + Duration::from_millis(1999);
        assert_eq!(limiter.take(now, Some(1)), Verdict::Flood);
    }

    #[test]
    fn a_long_message_is_refused() {
        let now = Instant::now();
        let mut limiter = Limiter::new(now);
        let longest = Some(MAX_MESSAGE_BYTES);
        assert_eq!(limiter.take(now, longest), Verdict::Take);
        let longer = Some(MAX_MESSAGE_BYTES + 1);
        assert_eq!(limiter.take(now, longer), Verdict::TooLong);
    }

    #[test]
    fn what_is_not_text_is_dropped_and_counted() {
        let now = Instant::now();
        let mut limiter = Limiter::new(now);
        for _ in 0..MAX_MESSAGES_A_SECOND {
            assert_eq!(limiter.take(now, None), Verdict::Drop);
        }
        assert_eq!(limiter.take(now, None), Verdict::Flood);
    }
}
