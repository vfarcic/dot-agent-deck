//! Notices a page whose script never yields. The engines' own signals do not
//! serve: WebKitGTK's `is-web-process-responsive` stayed true through a loop, and
//! WebKit's on macOS is private.

use std::time::Duration;

use crate::limits::MAX_PAGE_MEMORY;

/// How often a page is asked to answer.
pub(crate) const BEAT: Duration = Duration::from_secs(1);

/// How long after one measurement of a page's memory the next one is, at most.
pub(crate) const SAMPLE: Duration = Duration::from_millis(100);

/// And at least, as each takes the processor some time.
const SOONEST: Duration = Duration::from_millis(10);

/// How much a page is taken to grow by in a second, in bytes: about the most seen
/// (`docs/develop/agent-page.md`).
const GROWTH: u64 = 12 * 1024 * 1024 * 1024;

/// A page that took this much more since it was last measured is growing.
const GROWING: u64 = 16 * 1024 * 1024;

/// How long to wait before a page is measured again, which had `before` and now has
/// `bytes`: as short as may be while it grows, and otherwise shorter the nearer it
/// is to [`MAX_PAGE_MEMORY`].
pub(crate) fn next_sample(before: u64, bytes: Option<u64>) -> Duration {
    let Some(bytes) = bytes else { return SAMPLE };
    if bytes.saturating_sub(before) >= GROWING {
        return SOONEST;
    }
    let room = MAX_PAGE_MEMORY.saturating_sub(bytes);
    Duration::from_secs_f64(room as f64 / GROWTH as f64).clamp(SOONEST, SAMPLE)
}

/// How many measurements in a row may fail before a page is ended, as one that
/// cannot be measured has no limit. Its process takes a while to start.
pub(crate) const UNSEEN: u32 = 200;

/// How long the process of an ended page has to be gone before the app says that it
/// runs on, and how long after each try to end it the next one is.
pub(crate) const GRACE: Duration = Duration::from_secs(3);
pub(crate) const RETRY: Duration = Duration::from_secs(3);

/// How many beats a page may leave unanswered. Beats are counted, not seconds,
/// and each waits for the app's main thread, so a page is not blamed for the
/// app being busy or the machine asleep.
const PATIENCE: u32 = 5;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Beat {
    Ask,
    Wait,
    Hung,
}

#[derive(Default)]
pub(crate) struct Watchdog {
    /// Beats since the question that has no answer yet.
    unanswered: Option<u32>,
}

impl Watchdog {
    pub(crate) fn beat(&mut self) -> Beat {
        match &mut self.unanswered {
            None => {
                self.unanswered = Some(0);
                Beat::Ask
            }
            Some(beats) => {
                *beats += 1;
                if *beats >= PATIENCE {
                    Beat::Hung
                } else {
                    Beat::Wait
                }
            }
        }
    }

    pub(crate) fn answered(&mut self) {
        self.unanswered = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_that_answers_is_never_hung() {
        let mut watchdog = Watchdog::default();
        for _ in 0..20 {
            assert_eq!(watchdog.beat(), Beat::Ask);
            for _ in 1..PATIENCE {
                assert_eq!(watchdog.beat(), Beat::Wait);
            }
            watchdog.answered();
        }
    }

    #[test]
    fn a_page_that_stops_answering_is_hung() {
        let mut watchdog = Watchdog::default();
        assert_eq!(watchdog.beat(), Beat::Ask);
        for _ in 1..PATIENCE {
            assert_eq!(watchdog.beat(), Beat::Wait);
        }
        assert_eq!(watchdog.beat(), Beat::Hung);
    }

    /// With the fastest growth seen on macOS and sleeps that end as late as they
    /// mostly did there, from wherever the page is when it starts to grow.
    #[test]
    fn a_page_that_grows_fast_is_seen_soon_after_the_limit() {
        const MIB: u64 = 1024 * 1024;
        const A_SECOND: f64 = (13 * 1024 * MIB) as f64;
        const LATE: Duration = Duration::from_millis(40);
        for start in (0..MAX_PAGE_MEMORY).step_by(MIB as usize) {
            let (mut before, mut bytes) = (start, start);
            while bytes <= MAX_PAGE_MEMORY {
                let slept = next_sample(before, Some(bytes)) + LATE;
                before = bytes;
                bytes += (A_SECOND * slept.as_secs_f64()) as u64;
            }
            let past = (bytes - MAX_PAGE_MEMORY) / MIB;
            assert!(past < 768, "from {} MiB: {past} MiB past", start / MIB);
        }
    }

    #[test]
    fn a_small_page_or_one_not_seen_yet_is_measured_seldom() {
        assert_eq!(next_sample(0, None), SAMPLE);
        assert_eq!(next_sample(0, Some(0)), SAMPLE);
        assert_eq!(next_sample(u64::MAX, Some(u64::MAX)), SOONEST);
    }
}
