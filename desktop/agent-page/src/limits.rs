//! How much a page may say.

use std::time::{Duration, Instant};

/// The longest message taken from a page, in bytes.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// A page that sends more messages than this in one second is ended: without a
/// limit one grew the app's process past 1.5 GB in seconds.
pub const MAX_MESSAGES_A_SECOND: u32 = 100;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Take,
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

    /// A message too long still counts, so a page cannot flood with those.
    pub(crate) fn take(&mut self, now: Instant, bytes: usize) -> Verdict {
        if now.duration_since(self.since) >= Duration::from_secs(1) {
            *self = Self::new(now);
        }
        self.count += 1;
        if self.count > MAX_MESSAGES_A_SECOND {
            Verdict::Flood
        } else if bytes > MAX_MESSAGE_BYTES {
            Verdict::TooLong
        } else {
            Verdict::Take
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
                assert_eq!(limiter.take(now, 1), Verdict::Take);
            }
        }
        let now = start + Duration::from_millis(1999);
        assert_eq!(limiter.take(now, 1), Verdict::Flood);
    }

    #[test]
    fn a_long_message_is_refused_and_counted() {
        let now = Instant::now();
        let mut limiter = Limiter::new(now);
        assert_eq!(limiter.take(now, MAX_MESSAGE_BYTES), Verdict::Take);
        for _ in 1..MAX_MESSAGES_A_SECOND {
            assert_eq!(limiter.take(now, MAX_MESSAGE_BYTES + 1), Verdict::TooLong);
        }
        assert_eq!(limiter.take(now, MAX_MESSAGE_BYTES + 1), Verdict::Flood);
    }
}
