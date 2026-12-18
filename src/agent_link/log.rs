//! PRD #2662 M2: one direction of the agent link as an ordered log.
//!
//! The sender numbers every sequenced frame ([`OutLog::push`]) and keeps it
//! until the peer acknowledges it ([`OutLog::ack`]); a reconnect replays
//! what is past the peer's `applied` ([`OutLog::after`]). The receiver keeps
//! one number ([`Applied`]) and drops anything at or below it, which removes
//! the overlap a replay can send twice. Together: every frame is applied
//! exactly once, in order, across any number of cuts — unless the sender's
//! bound dropped it, which the sender reports with an [`Event::Gap`].

use std::collections::VecDeque;

use super::frame::{Event, Sequenced};

/// The host's outbound log keeps this many bytes of unacked `OUT`/`EVENT`
/// entries: 8× the daemon's 1 MiB scrollback.
pub const HOST_LOG_BYTES: usize = 8 << 20;

/// The host's outbound log keeps at most this many unacked hook events.
pub const HOST_LOG_HOOKS: usize = 4096;

/// The daemon's outbound log (keystrokes, starts, signals) keeps this many
/// bytes; past it, a write fails rather than the log growing. Keystrokes
/// take at most half of it, by the log's own weights
/// ([`Sequenced::weight`]), so the other half is left to starts and
/// signals however many small keystroke frames wait for the host; the one
/// exception is the first entry of an empty log ([`Bound::Refuse`]).
pub const DAEMON_LOG_BYTES: usize = 256 << 10;

/// The host's outbound log keeps at most this many bytes of logical
/// connection frames ([`Sequenced::is_conn`]) and the peer evidence opened
/// with them (`MAIL {peer}`) waiting for the daemon, plus at most, for each
/// connection open or opening (`agent_host::conns::CONNECTIONS` at once),
/// one chunk read after its room was checked, its open and peer evidence
/// when it found room together with others, and its end. They are never
/// shed: past it, the host stops reading the agent's connections, and opens
/// no new one, until the daemon has caught up (re-audit N1).
pub const HOST_CONN_BYTES: usize = 4 << 20;

/// The host's outbound log keeps at most this many bytes of receipt records
/// (`MAIL {record}`, [`OutLog::record_bytes`]) waiting for the daemon
/// (review NB1). They are never shed either: past it, the host's mail thread
/// stops sending records until the daemon has acknowledged some, and
/// answers no sync meanwhile (`agent_host::mail`).
pub const HOST_MAIL_BYTES: usize = 1 << 20;

/// What a log does when it is full.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bound {
    /// The host's: drop the oldest output, then the oldest hook events
    /// (also past `max_hooks` of them), never a `started` or `exited` nor a
    /// logical connection's frame (the host bounds those itself, at
    /// [`HOST_CONN_BYTES`]), and say so with a gap. A hook event that alone weighs more than
    /// `max_bytes` is refused.
    DropOldestOutput { max_bytes: usize, max_hooks: usize },
    /// The daemon's: refuse the new entry, an `IN` entry already when the
    /// `IN` entries kept would weigh more than half of `max_bytes`, and a
    /// logical connection's entry when those kept would weigh more than a
    /// quarter of it, so starts and signals always keep room.
    /// Neither cap applies to an empty log, which takes any one entry, so an
    /// entry heavier than its cap is not refused forever; an `IN` entry
    /// heavier than half of `max_bytes` can then fill more than its half.
    /// The daemon's pane writer sends at most `remote_pty::IN_CHUNK` (16 KiB)
    /// a frame, well inside half of [`DAEMON_LOG_BYTES`].
    Refuse { max_bytes: usize },
}

impl Bound {
    /// The host's bound.
    pub const HOST: Bound = Bound::DropOldestOutput {
        max_bytes: HOST_LOG_BYTES,
        max_hooks: HOST_LOG_HOOKS,
    };
    /// The daemon's bound.
    pub const DAEMON: Bound = Bound::Refuse {
        max_bytes: DAEMON_LOG_BYTES,
    };
}

/// A push the [`Bound::Refuse`] bound turned away.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the agent link's outbound log is full ({bytes} bytes waiting for the agent host)")]
pub struct LogFull {
    pub bytes: usize,
}

/// The sender's half: numbered entries kept until acknowledged.
#[derive(Debug)]
pub struct OutLog {
    entries: VecDeque<(u64, Sequenced)>,
    /// The `seq` the last pushed entry got; 0 before any.
    tail: u64,
    /// The newest `seq` the peer acknowledged.
    acked: u64,
    bytes: usize,
    /// What the kept `IN` entries weigh.
    in_bytes: usize,
    /// What the kept logical connection entries weigh ([`is_conn_entry`]).
    conn_bytes: usize,
    /// What the kept receipt records weigh ([`is_record`]).
    record_bytes: usize,
    hooks: usize,
    bound: Bound,
}

impl OutLog {
    pub fn new(bound: Bound) -> Self {
        Self {
            entries: VecDeque::new(),
            tail: 0,
            acked: 0,
            bytes: 0,
            in_bytes: 0,
            conn_bytes: 0,
            record_bytes: 0,
            hooks: 0,
            bound,
        }
    }

    /// Number `body` and keep it until acknowledged; its `seq`.
    ///
    /// Under [`Bound::DropOldestOutput`] the room is made *before* `body`
    /// goes in, so the gap that reports what went comes ahead of it: a gap
    /// never follows the `exited` that ends a generation.
    /// Whether a [`Bound::Refuse`] log has room for `body` now; a
    /// [`Bound::DropOldestOutput`] log makes room instead, so it always
    /// does.
    pub fn fits(&self, body: &Sequenced) -> bool {
        let Bound::Refuse { max_bytes } = self.bound else {
            return true;
        };
        let weight = body.weight();
        // Review B3: a start or a mail entry heavier than the whole log, or
        // one whose frame the peer would refuse, never fits, empty log or
        // not: a sequenced frame is replayed until acknowledged, so one the
        // host cannot read would be sent again on every reconnect. They are
        // the entries whose size a message or a start's request decides, and
        // the JSON bodies whose escaping can take a frame past the bound; the
        // byte entries are cut into small chunks by their writers.
        if matches!(body, Sequenced::Start(_) | Sequenced::Mail(_))
            && (weight > max_bytes || body.frame_len() > super::frame::MAX_FRAME_BYTES)
        {
            return false;
        }
        let keystrokes = matches!(body, Sequenced::In(_));
        self.entries.is_empty()
            || !(self.bytes + weight > max_bytes
                || (keystrokes && self.in_bytes + weight > max_bytes / 2)
                || (is_conn_entry(body) && self.conn_bytes + weight > max_bytes / 4))
    }

    pub fn push(&mut self, body: Sequenced) -> Result<u64, LogFull> {
        let weight = body.weight();
        match self.bound {
            Bound::Refuse { .. } => {
                if !self.fits(&body) {
                    return Err(LogFull { bytes: self.bytes });
                }
            }
            Bound::DropOldestOutput {
                max_bytes,
                max_hooks,
            } => {
                if is_hook(&body) && weight + GAP_WEIGHT > max_bytes {
                    return Err(LogFull { bytes: self.bytes });
                }
                self.shed(weight, usize::from(is_hook(&body)), max_bytes, max_hooks);
            }
        }
        Ok(self.append(body))
    }

    fn append(&mut self, body: Sequenced) -> u64 {
        self.tail += 1;
        self.bytes += body.weight();
        if matches!(body, Sequenced::In(_)) {
            self.in_bytes += body.weight();
        }
        if is_conn_entry(&body) {
            self.conn_bytes += body.weight();
        }
        if is_record(&body) {
            self.record_bytes += body.weight();
        }
        if is_hook(&body) {
            self.hooks += 1;
        }
        self.entries.push_back((self.tail, body));
        self.tail
    }

    /// Make room for an entry of `weight` bytes that is `hooks` hook events:
    /// drop the oldest hook events while their count would pass
    /// `max_hooks`, then the oldest output, then the oldest hook events,
    /// while the bytes would pass `max_bytes` (a gap's weight included).
    /// What went is reported as one gap at the tail, widening (and
    /// replacing) an unacked gap already there.
    fn shed(&mut self, weight: usize, hooks: usize, max_bytes: usize, max_hooks: usize) {
        let mut lost: Option<(u64, u64)> = None;
        let mut widen = |seq: u64| {
            lost = Some(match lost {
                Some((from, to)) => (from.min(seq), to.max(seq)),
                None => (seq, seq),
            });
        };
        while self.hooks + hooks > max_hooks {
            let Some(at) = self.entries.iter().position(|(_, b)| is_hook(b)) else {
                break;
            };
            let (seq, body) = self.entries.remove(at).expect("position is in range");
            self.forget(&body);
            widen(seq);
        }
        while self.bytes + weight + GAP_WEIGHT > max_bytes {
            let at = self
                .entries
                .iter()
                .position(|(_, b)| matches!(b, Sequenced::Out { .. }))
                .or_else(|| self.entries.iter().position(|(_, b)| is_hook(b)));
            let Some(at) = at else {
                break;
            };
            let (seq, body) = self.entries.remove(at).expect("position is in range");
            self.forget(&body);
            widen(seq);
        }
        let Some((mut from, mut to)) = lost else {
            return;
        };
        if let Some(at) = self
            .entries
            .iter()
            .position(|(_, b)| matches!(b, Sequenced::Event(Event::Gap { .. })))
        {
            let (_, body) = self.entries.remove(at).expect("position is in range");
            self.forget(&body);
            if let Sequenced::Event(Event::Gap { lost_from, lost_to }) = body {
                from = from.min(lost_from);
                to = to.max(lost_to);
            }
        }
        self.append(Sequenced::Event(Event::Gap {
            lost_from: from,
            lost_to: to,
        }));
    }

    fn forget(&mut self, body: &Sequenced) {
        self.bytes -= body.weight();
        if matches!(body, Sequenced::In(_)) {
            self.in_bytes -= body.weight();
        }
        if is_conn_entry(body) {
            self.conn_bytes -= body.weight();
        }
        if is_record(body) {
            self.record_bytes -= body.weight();
        }
        if is_hook(body) {
            self.hooks -= 1;
        }
    }

    /// The peer applied everything up to `seq`: forget it.
    pub fn ack(&mut self, seq: u64) {
        let seq = seq.min(self.tail);
        if seq <= self.acked {
            return;
        }
        self.acked = seq;
        while let Some((front, _)) = self.entries.front() {
            if *front > seq {
                break;
            }
            let (_, body) = self.entries.pop_front().expect("front exists");
            self.forget(&body);
        }
    }

    /// PRD #2662 M9a: number this log on from `seq`, the newest entry the
    /// peer applied from the process this one replaces, as if that process's
    /// entries had been this log's and acknowledged. What was pushed already
    /// is numbered after them. Only a log nothing was acknowledged from yet
    /// moves.
    pub fn continue_after(&mut self, seq: u64) {
        if self.acked != 0 || seq == 0 {
            return;
        }
        for (entry, _) in &mut self.entries {
            *entry += seq;
        }
        self.tail += seq;
        self.acked = seq;
    }

    /// PRD #2662 M9a: drop every logical connection's entry, its peer
    /// evidence included ([`is_conn_entry`]): the daemon they were for is
    /// gone. Their numbers are skipped, which the peer's [`Applied`] allows.
    pub fn drop_conn_entries(&mut self) -> usize {
        let before = self.entries.len();
        let kept: VecDeque<_> = std::mem::take(&mut self.entries)
            .into_iter()
            .filter(|(_, body)| {
                let conn = is_conn_entry(body);
                if conn {
                    self.bytes -= body.weight();
                    self.conn_bytes -= body.weight();
                }
                !conn
            })
            .collect();
        self.entries = kept;
        before - self.entries.len()
    }

    /// The kept entries numbered after `seq`, oldest first.
    pub fn after(&self, seq: u64) -> impl Iterator<Item = &(u64, Sequenced)> {
        self.entries.iter().filter(move |(s, _)| *s > seq)
    }

    /// Whether any entry waits for the peer's acknowledgement.
    pub fn pending(&self) -> bool {
        !self.entries.is_empty()
    }

    /// The oldest kept `seq`, 0 when nothing is kept.
    pub fn head(&self) -> u64 {
        self.entries.front().map_or(0, |(s, _)| *s)
    }

    /// The newest `seq` assigned, 0 before any.
    pub fn tail(&self) -> u64 {
        self.tail
    }

    /// The newest `seq` the peer acknowledged.
    #[cfg(test)]
    pub fn acked(&self) -> u64 {
        self.acked
    }

    /// The bytes the kept entries weigh.
    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// The bytes the kept logical connection entries weigh
    /// ([`is_conn_entry`]).
    pub fn conn_bytes(&self) -> usize {
        self.conn_bytes
    }

    /// The bytes the kept receipt records (`MAIL {record}`) weigh, which
    /// the host keeps under [`HOST_MAIL_BYTES`].
    pub fn record_bytes(&self) -> usize {
        self.record_bytes
    }

    /// How many entries are kept.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// What a gap entry weighs ([`Sequenced::weight`]), kept free by the
/// host's bound so the gap that reports a drop fits too.
const GAP_WEIGHT: usize = 64;

fn is_hook(body: &Sequenced) -> bool {
    matches!(body, Sequenced::Event(Event::Hook { .. }))
}

/// Whether `body` counts against the logical connections' bound: one of
/// their frames, or the peer evidence the host sends when it opens one.
fn is_conn_entry(body: &Sequenced) -> bool {
    body.is_conn() || matches!(body, Sequenced::Mail(super::frame::Mail::Peer { .. }))
}

fn is_record(body: &Sequenced) -> bool {
    matches!(body, Sequenced::Mail(super::frame::Mail::Record { .. }))
}

/// The receiver's half: the newest `seq` applied.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Applied(pub u64);

impl Applied {
    /// Whether the entry numbered `seq` is new, recording it as applied
    /// when it is. A replay's overlap, and anything older, is not.
    pub fn admit(&mut self, seq: u64) -> bool {
        if seq <= self.0 {
            return false;
        }
        self.0 = seq;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review NN3: a start whose escaped JSON would pass the largest frame
    /// weighs little by the log's measure, and is still refused, empty log
    /// or not, while one that fits goes.
    #[test]
    fn a_start_whose_frame_is_too_large_never_fits() {
        use super::super::frame::{MAX_FRAME_BYTES, StartSpec};
        let start = |value: String| {
            Sequenced::Start(Box::new(StartSpec {
                generation: 1,
                agent_type: None,
                command: None,
                shell: None,
                cwd: None,
                env: vec![("BIG".into(), value)],
                rows: 24,
                cols: 80,
                role: None,
                allow: Vec::new(),
                allow_revision: 0,
                checkout: None,
            }))
        };
        // Six bytes of JSON for each control character.
        let huge = start("\u{1}".repeat(MAX_FRAME_BYTES / 6 + 1));
        assert!(huge.weight() <= DAEMON_LOG_BYTES, "{}", huge.weight());
        assert!(huge.frame_len() > MAX_FRAME_BYTES);
        let mut log = OutLog::new(Bound::DAEMON);
        assert!(log.is_empty());
        assert!(!log.fits(&huge));
        assert!(log.push(huge).is_err());
        assert!(log.push(start("small".into())).is_ok());
    }

    /// Many one-byte keystroke frames waiting for an ack (the link down)
    /// weigh far more than their bytes; they fill only their half of the
    /// daemon's log, and a signal and a start pushed after them still fit.
    #[test]
    fn small_keystrokes_leave_room_for_a_signal_and_a_start() {
        let mut log = OutLog::new(Bound::DAEMON);
        let mut pushed = 0usize;
        while log.push(Sequenced::In(vec![b'x'])).is_ok() {
            pushed += 1;
        }
        assert!(pushed > 0);
        assert!(log.bytes() <= DAEMON_LOG_BYTES / 2, "{}", log.bytes());
        assert!(
            pushed < (DAEMON_LOG_BYTES / 2) / 16,
            "the per-frame weight is counted: {pushed}"
        );
        log.push(Sequenced::Signal {
            generation: 1,
            signo: 15,
        })
        .expect("a signal fits");
        log.push(Sequenced::Start(Box::new(super::super::frame::StartSpec {
            generation: 2,
            agent_type: None,
            command: None,
            shell: None,
            cwd: None,
            env: Vec::new(),
            rows: 24,
            cols: 80,
            role: None,
            allow: Vec::new(),
            allow_revision: 0,
            checkout: None,
        })))
        .expect("a start fits");
        // Once acked, keystrokes fit again.
        log.ack(log.tail());
        log.push(Sequenced::In(vec![b'y'])).expect("room again");
    }

    fn out(n: usize) -> Sequenced {
        Sequenced::Out {
            generation: 1,
            bytes: vec![b'x'; n],
        }
    }

    /// Entries are numbered from 1 and replayed from the peer's applied.
    #[test]
    fn entries_are_numbered_and_replayed_after_a_seq() {
        let mut log = OutLog::new(Bound::DAEMON);
        for _ in 0..5 {
            log.push(Sequenced::In(b"a".to_vec())).unwrap();
        }
        assert_eq!(log.tail(), 5);
        let after: Vec<u64> = log.after(2).map(|(s, _)| *s).collect();
        assert_eq!(after, vec![3, 4, 5]);
    }

    /// An ack forgets what it covers and never more than was assigned.
    #[test]
    fn an_ack_forgets_what_it_covers() {
        let mut log = OutLog::new(Bound::DAEMON);
        for _ in 0..5 {
            log.push(Sequenced::In(b"a".to_vec())).unwrap();
        }
        log.ack(3);
        assert_eq!(log.head(), 4);
        assert_eq!(log.len(), 2);
        log.ack(2);
        assert_eq!(log.acked(), 3, "an older ack moves nothing back");
        log.ack(99);
        assert!(log.is_empty());
        assert_eq!(log.acked(), 5, "an ack past the tail stops at the tail");
        assert_eq!(log.bytes(), 0);
    }

    /// The daemon's bound refuses rather than grows, but never refuses the
    /// first entry of an empty log.
    #[test]
    fn the_daemon_bound_refuses_when_full() {
        let mut log = OutLog::new(Bound::Refuse { max_bytes: 100 });
        log.push(Sequenced::In(vec![0; 500]))
            .expect("an empty log takes one");
        assert!(log.push(Sequenced::In(vec![0; 1])).is_err());
        log.ack(1);
        log.push(Sequenced::In(vec![0; 10])).expect("room again");
    }

    /// The host's bound drops the oldest output, never a start or an exit,
    /// and reports one gap that widens as more goes.
    #[test]
    fn the_host_bound_drops_oldest_output_and_reports_one_gap() {
        let mut log = OutLog::new(Bound::DropOldestOutput {
            max_bytes: 1000,
            max_hooks: 10,
        });
        log.push(Sequenced::Event(Event::Started {
            generation: 1,
            pid: Some(5),
            cwd: None,
            copies: None,
        }))
        .unwrap();
        for _ in 0..30 {
            log.push(out(100)).unwrap();
        }
        assert!(log.bytes() <= 1000, "within the bound: {}", log.bytes());
        let entries: Vec<_> = log.after(0).cloned().collect();
        assert!(
            matches!(entries[0].1, Sequenced::Event(Event::Started { .. })),
            "the start is kept"
        );
        let gaps: Vec<_> = entries
            .iter()
            .filter_map(|(_, b)| match b {
                Sequenced::Event(Event::Gap { lost_from, lost_to }) => Some((*lost_from, *lost_to)),
                _ => None,
            })
            .collect();
        assert_eq!(gaps.len(), 1, "one gap, widened: {gaps:?}");
        let (from, to) = gaps[0];
        assert_eq!(from, 2, "the oldest output went first");
        let kept_out: Vec<u64> = entries
            .iter()
            .filter(|(_, b)| matches!(b, Sequenced::Out { .. }))
            .map(|(s, _)| *s)
            .collect();
        assert!(kept_out.iter().all(|s| *s > to), "{kept_out:?} after {to}");
    }

    /// Past the hook cap the oldest hook events go, with a gap.
    #[test]
    fn the_host_bound_caps_hook_events() {
        let mut log = OutLog::new(Bound::DropOldestOutput {
            max_bytes: 1 << 20,
            max_hooks: 3,
        });
        for conn in 0..6 {
            log.push(Sequenced::Event(Event::hook(conn, b"{}")))
                .unwrap();
        }
        let hooks: Vec<u32> = log
            .after(0)
            .filter_map(|(_, b)| match b {
                Sequenced::Event(Event::Hook { conn, .. }) => Some(*conn),
                _ => None,
            })
            .collect();
        assert_eq!(hooks, vec![3, 4, 5]);
    }

    fn kinds(log: &OutLog) -> Vec<&'static str> {
        log.after(0)
            .map(|(_, b)| match b {
                Sequenced::Out { .. } => "out",
                Sequenced::Event(Event::Hook { .. }) => "hook",
                Sequenced::Event(Event::Started { .. }) => "started",
                Sequenced::Event(Event::Exited { .. }) => "exited",
                Sequenced::Event(Event::Gap { .. }) => "gap",
                _ => "other",
            })
            .collect()
    }

    /// The `exited` that tips the log over its bound still comes last: the
    /// gap that reports the output dropped for it goes ahead of it.
    #[test]
    fn a_gap_never_follows_the_exit() {
        let mut log = OutLog::new(Bound::DropOldestOutput {
            max_bytes: 1000,
            max_hooks: 10,
        });
        for _ in 0..8 {
            log.push(out(100)).unwrap();
        }
        // 8 x 116 bytes: the exit's 64 tips it over.
        log.push(Sequenced::Event(Event::Exited {
            generation: 1,
            code: Some(0),
            signal: None,
            error: None,
        }))
        .unwrap();
        let kinds = kinds(&log);
        assert_eq!(kinds.last(), Some(&"exited"), "{kinds:?}");
        assert!(kinds.contains(&"gap"), "output was dropped: {kinds:?}");
        assert!(log.bytes() <= 1000, "{}", log.bytes());
    }

    /// Hook events alone, each well under the bound, are held to the byte
    /// bound by dropping the oldest, with a gap; a hook event bigger than
    /// the whole bound is refused rather than kept.
    #[test]
    fn hook_events_are_held_to_the_byte_bound() {
        let mut log = OutLog::new(Bound::DropOldestOutput {
            max_bytes: 10_000,
            max_hooks: 4096,
        });
        for conn in 0..20 {
            log.push(Sequenced::Event(Event::hook(conn, &[b'x'; 1500])))
                .unwrap();
            assert!(log.bytes() <= 10_000, "after hook {conn}: {}", log.bytes());
        }
        let kinds = kinds(&log);
        assert!(kinds.contains(&"gap"), "{kinds:?}");
        let hooks: Vec<u32> = log
            .after(0)
            .filter_map(|(_, b)| match b {
                Sequenced::Event(Event::Hook { conn, .. }) => Some(*conn),
                _ => None,
            })
            .collect();
        assert_eq!(hooks.last(), Some(&19), "the newest is kept: {hooks:?}");
        assert!(hooks.len() < 20, "the oldest went: {hooks:?}");

        let before = log.bytes();
        assert!(
            log.push(Sequenced::Event(Event::hook(99, &[b'x'; 20_000])))
                .is_err(),
            "a hook bigger than the bound is refused"
        );
        assert_eq!(log.bytes(), before, "and nothing was dropped for it");
    }

    /// Output and hooks together: output goes first, then hooks, and the
    /// bound holds.
    #[test]
    fn output_goes_before_hooks_when_both_are_kept() {
        let mut log = OutLog::new(Bound::DropOldestOutput {
            max_bytes: 3000,
            max_hooks: 4096,
        });
        log.push(Sequenced::Event(Event::hook(1, &[b'x'; 600])))
            .unwrap();
        for _ in 0..10 {
            log.push(out(200)).unwrap();
        }
        assert!(
            kinds(&log).contains(&"hook"),
            "output went before the hook: {:?}",
            kinds(&log)
        );
        for conn in 2..8 {
            log.push(Sequenced::Event(Event::hook(conn, &[b'x'; 600])))
                .unwrap();
        }
        assert!(log.bytes() <= 3000, "{}", log.bytes());
        assert!(!kinds(&log).contains(&"out"), "{:?}", kinds(&log));
    }

    /// A replay's overlap is not applied twice.
    #[test]
    fn applied_admits_each_seq_once() {
        let mut applied = Applied::default();
        assert!(applied.admit(1));
        assert!(applied.admit(2));
        assert!(!applied.admit(2));
        assert!(!applied.admit(1));
        assert!(applied.admit(5), "a gap in numbering is admitted");
        assert!(!applied.admit(4));
    }
}
