//! Notices a page whose script never yields. The engines' own signals do not
//! serve: WebKitGTK's `is-web-process-responsive` stayed true through a loop, and
//! WebKit's on macOS is private.

use std::time::Duration;

/// How often a page is asked to answer.
pub(crate) const BEAT: Duration = Duration::from_secs(1);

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
}
