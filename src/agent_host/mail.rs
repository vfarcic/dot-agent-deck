//! PRD #2662 M3 (decision 6): the agent's receipt spool, kept by the host
//! beside the agent, and what the host tells the daemon about the agent's
//! mail.
//!
//! The agent's receivers — Claude's waiter, its prompt hook, `inbox fetch`
//! — work as they do beside a local daemon: they read an attempt's caps and
//! revoke marker from the generation spool `DOT_AGENT_DECK_INBOX_SPOOL`
//! names, and publish their cap-bound records into it. Here that spool is
//! the host's own, under the hook socket's directory, which is the agent's;
//! nothing in it names a path on the daemon's machine.
//!
//! - The daemon's [`Mail::Caps`], [`Mail::Revoke`] and [`Mail::Remove`] are
//!   applied to it in the order the daemon sent them, before anything the
//!   daemon sent after them reaches the agent ([`super::Host::run_inbound`]
//!   waits for each).
//! - Every record the agent publishes is sent back once ([`Mail::Record`]):
//!   before the bytes of any of the agent's hook connections go on (a
//!   receiver publishes its record before it reports on its connection, so
//!   the record reaches the daemon first), every [`FLUSH_EVERY`], before a
//!   generation's exit (for at most [`EXIT_DRAIN`]: the daemon stops taking
//!   a generation's records once it reads its exit, review Q7), and for a
//!   [`Mail::Sync`], whose [`Mail::Synced`] follows only a whole scan of the
//!   spool that started after the sync arrived.
//! - The records waiting for the daemon weigh at most [`HOST_MAIL_BYTES`]
//!   (review NB1): once fewer than one record's weight ([`MAIL_WEIGHT`])
//!   is left under it, the host sends no more and scans no further until
//!   the daemon acknowledges some, and a scan that had to leave a record
//!   unsent answers no sync, so a [`Mail::Synced`] never passes a record the
//!   host did not keep for the daemon.
//! - A message too long for the agent's hand-overs comes whole
//!   ([`Mail::Copy`]) and is kept as a file in the agent's own home, which
//!   the hand-over names, before anything the daemon sent after it reaches
//!   the agent. The newest [`MAX_COPIES`] are kept.
//! - Who opened each hook connection: the peer's pid, its ancestry as this
//!   host's process table reads it, and the agent's own process
//!   ([`peer_evidence`]), which the daemon admits the agent's receivers with.
//!
//! The spool's files are the agent's: its directories are the agent's uid's
//! and owner-only, as a local spool is the deck user's. When the host runs
//! as root with an agent uid, the one thread that touches the spool takes
//! that uid for itself first (Linux keeps credentials per thread), so the
//! rest of the host keeps its own.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::agent_link::frame::{MAIL_WEIGHT, Mail, PeerProc, Sequenced};
use crate::agent_link::log::HOST_MAIL_BYTES;
use crate::agent_link::mail::{MAX_COPIES, copy_name};
use crate::agent_link::session::LinkEnd;
use crate::inbox_receipt::{
    Admission, Admit, AttemptCaps, Cap, GenerationSpool, RecordBody, RecordKey, RecordScanner,
    Spool,
};

/// How often the host sends records the agent published that nothing else
/// sent yet.
pub const FLUSH_EVERY: Duration = Duration::from_millis(250);

/// The longest a generation's exit waits for its records to be sent ahead
/// of it ([`Mailroom::flush_blocking`]).
pub const EXIT_DRAIN: Duration = Duration::from_secs(2);

/// The scan passes one flush takes at most; a spool with more records than
/// that is finished by the next.
const PASSES_PER_FLUSH: usize = 32;

/// The longest ancestry [`peer_evidence`] reads.
const MAX_CHAIN: usize = 64;

/// The host's side of the agent's mail: a thread of its own that owns the
/// spool.
pub struct Mailroom {
    jobs: std::sync::mpsc::Sender<Job>,
}

type Job = Box<dyn FnOnce(&mut Room) + Send>;

/// What the spool thread keeps.
struct Room {
    link: Arc<LinkEnd>,
    /// The directory the spool's root goes in, the agent's.
    base: PathBuf,
    spool: Option<Spool>,
    /// Why there is no spool, once that is known for good.
    failed: Option<String>,
    gens: HashMap<u32, GenRoom>,
    /// Where long messages' copies go, in the agent's home; `None` keeps
    /// none.
    copies: Option<PathBuf>,
    /// The copies written, by file name, oldest first.
    written: std::collections::VecDeque<String>,
    /// The most the records waiting in the link's log may weigh:
    /// [`HOST_MAIL_BYTES`], smaller in tests.
    mail_cap: usize,
}

struct GenRoom {
    pane: String,
    agent: String,
    spool: GenerationSpool,
    scanner: Option<RecordScanner>,
    /// Records already sent, so each goes once; at most [`MAX_SENT`].
    sent: Sent,
    /// Whole scans this generation's spool has had.
    cycles: u64,
    /// Whether the scanner is between scans (the next pass starts one).
    at_boundary: bool,
    /// Syncs to answer, each once a scan has ended whose start followed it.
    pending: Vec<(u32, u64)>,
    /// Audit M2: the number of the latest scan that ended without an error.
    /// A sync is answered only by such a scan: one that could not read a
    /// record must not tell the daemon the record is absent.
    last_clean: Option<u64>,
    /// Review NB1: the scan in progress found a record it could not send,
    /// the link's log holding [`Room::mail_cap`] of records already; it
    /// answers no sync, and the next scan finds that record again.
    withheld: bool,
}

impl Mailroom {
    /// Start the spool thread: the spool goes under `base` (made on the
    /// first generation) and long messages' copies in `copies`, run as
    /// `agent_uid` when the host is root.
    pub fn start(
        link: Arc<LinkEnd>,
        base: PathBuf,
        copies: Option<PathBuf>,
        agent_uid: Option<u32>,
    ) -> Self {
        Self::start_capped(link, base, copies, agent_uid, HOST_MAIL_BYTES)
    }

    /// [`Self::start`] with the records waiting in the link's log kept under
    /// `mail_cap` bytes.
    fn start_capped(
        link: Arc<LinkEnd>,
        base: PathBuf,
        copies: Option<PathBuf>,
        agent_uid: Option<u32>,
        mail_cap: usize,
    ) -> Self {
        let (jobs, rx) = std::sync::mpsc::channel::<Job>();
        let spawned = std::thread::Builder::new()
            .name("agent-host-mail".into())
            .spawn(move || {
                let mut room = Room {
                    link,
                    base,
                    spool: None,
                    failed: None,
                    gens: HashMap::new(),
                    copies,
                    written: std::collections::VecDeque::new(),
                    mail_cap,
                };
                if let Err(why) = become_agent(agent_uid) {
                    tracing::warn!(why, "agent host: the receipt spool cannot run as the agent");
                    room.failed = Some(why);
                }
                while let Ok(job) = rx.recv() {
                    job(&mut room);
                }
            });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "agent host: no thread for the receipt spool");
        }
        Self { jobs }
    }

    /// Run `f` on the spool thread; `None` when it is gone.
    async fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Room) -> T + Send + 'static,
    ) -> Option<T> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.jobs
            .send(Box::new(move |room| {
                let _ = tx.send(f(room));
            }))
            .ok()?;
        rx.await.ok()
    }

    /// A spool for `generation` of the agent `agent` in `pane`, ending the
    /// older generations' ones: the value of `DOT_AGENT_DECK_INBOX_SPOOL`
    /// for it, `None` when there is none (its receivers then say so).
    pub async fn open(&self, generation: u32, pane: String, agent: String) -> Option<PathBuf> {
        self.call(move |room| room.open(generation, pane, agent))
            .await
            .flatten()
    }

    /// Apply the daemon's mail, in the order it came.
    pub async fn apply(&self, mail: Mail) {
        self.call(move |room| room.apply(mail)).await;
    }

    /// Send the daemon every record the agent published that it was not
    /// sent yet.
    pub async fn flush(&self) {
        self.call(|room| room.flush_all()).await;
    }

    /// [`Self::flush`] from a thread that is not the runtime's, waiting at
    /// most `limit` for it: whether every record the agent published was
    /// sent. `false` when it did not finish within `limit`, and when it
    /// stopped with records unsent: no room under the bound on records
    /// waiting for the daemon, [`PASSES_PER_FLUSH`] reached, or a scan that
    /// met an error (review R4-7). A generation's exit waits for it, so the
    /// records its agent published before it exited reach the daemon ahead
    /// of the exit (review Q7).
    pub fn flush_blocking(&self, limit: Duration) -> bool {
        let (tx, rx) = std::sync::mpsc::channel();
        let sent = self.jobs.send(Box::new(move |room| {
            let _ = tx.send(room.flush_all());
        }));
        sent.is_ok() && rx.recv_timeout(limit) == Ok(true)
    }
}

impl Room {
    fn open(&mut self, generation: u32, pane: String, agent: String) -> Option<PathBuf> {
        if let Some(why) = &self.failed {
            tracing::debug!(why, "agent host: no receipt spool");
            return None;
        }
        let older: Vec<u32> = self
            .gens
            .keys()
            .copied()
            .filter(|g| *g != generation)
            .collect();
        for old in older {
            self.close(old);
        }
        if self.spool.is_none() {
            match Spool::start(&self.base) {
                Ok(spool) => self.spool = Some(spool),
                Err(e) => {
                    tracing::warn!(error = %e, base = %self.base.display(), "agent host: cannot start the receipt spool");
                    return None;
                }
            }
        }
        let spool = self.spool.as_ref()?;
        let (pane_dir, agent_dir) = (
            crate::inbox::encode_token(&pane),
            crate::inbox::encode_token(&agent),
        );
        let generation_spool = match spool.generation(&pane_dir, &agent_dir) {
            Ok(g) => g,
            Err(e) => {
                tracing::warn!(error = %e, "agent host: cannot make the generation's receipt spool");
                return None;
            }
        };
        let scanner = generation_spool.scanner().ok();
        self.gens.insert(
            generation,
            GenRoom {
                pane: pane_dir,
                agent: agent_dir,
                spool: generation_spool,
                scanner,
                sent: Sent::default(),
                cycles: 0,
                at_boundary: true,
                pending: Vec::new(),
                last_clean: None,
                withheld: false,
            },
        );
        Some(spool.instance_path())
    }

    fn close(&mut self, generation: u32) {
        // Review S2: what the outgoing generation published and was not sent
        // yet goes before its spool does.
        self.flush(generation);
        if let Some(gen_room) = self.gens.remove(&generation)
            && let Some(spool) = self.spool.as_ref()
            && let Err(e) = spool.remove_generation(&gen_room.pane, &gen_room.agent)
        {
            tracing::debug!(error = %e, "agent host: could not remove an old generation's receipts");
        }
    }

    fn apply(&mut self, mail: Mail) {
        match mail {
            Mail::Caps {
                generation,
                msg,
                a,
                e,
                handed,
                commit,
            } => {
                let Some(gen_room) = self.gens.get(&generation) else {
                    return;
                };
                let caps = match (Cap::from_hex(&handed), Cap::from_hex(&commit)) {
                    (Some(handed), Some(commit)) => AttemptCaps { handed, commit },
                    _ => {
                        tracing::warn!("agent host: the daemon sent malformed caps");
                        return;
                    }
                };
                if let Err(err) = gen_room.spool.write_caps(&msg, a, e, &caps) {
                    tracing::warn!(error = %err, "agent host: could not write an attempt's caps");
                }
            }
            Mail::Revoke {
                generation,
                msg,
                a,
                e,
            } => {
                if let Some(gen_room) = self.gens.get(&generation)
                    && let Err(err) = gen_room.spool.write_revoke(&msg, a, e)
                {
                    tracing::warn!(error = %err, "agent host: could not mark an attempt revoked");
                }
            }
            Mail::Remove {
                generation,
                msg,
                a,
                e,
            } => {
                if let Some(gen_room) = self.gens.get_mut(&generation) {
                    let _ = gen_room.spool.remove_attempt(&msg, a, e);
                    gen_room.sent.forget_attempt(&msg, a, e);
                }
            }
            Mail::Sync { generation, n } => {
                match self.gens.get_mut(&generation) {
                    Some(gen_room) => {
                        let target = gen_room.cycles + if gen_room.at_boundary { 1 } else { 2 };
                        gen_room.pending.push((n, target));
                    }
                    // Nothing of that generation is kept here: nothing to
                    // send ahead of the answer.
                    None => {
                        let _ = self
                            .link
                            .push(Sequenced::Mail(Mail::Synced { generation, n }));
                        return;
                    }
                }
                self.flush(generation);
            }
            Mail::Copy {
                generation,
                msg,
                text,
            } => {
                let kept = if self.gens.contains_key(&generation) {
                    self.copy(&msg, &text)
                } else {
                    Err(std::io::Error::other("its generation is not running here"))
                };
                if let Err(error) = &kept {
                    tracing::warn!(%error, "agent host: could not keep a long message's copy");
                }
                // Review Q9: the daemon names the copy to the agent only
                // once this says it is there.
                let _ = self.link.push(Sequenced::Mail(Mail::Copied {
                    generation,
                    msg,
                    ok: kept.is_ok(),
                }));
            }
            Mail::Record { .. } | Mail::Peer { .. } | Mail::Synced { .. } | Mail::Copied { .. } => {
                tracing::warn!("agent host: the daemon sent mail only the host sends");
            }
        }
    }

    /// Keep `text` as message `msg`'s copy: written whole beside its name
    /// and renamed onto it, owner-only, in an owner-only directory.
    ///
    /// Audit L1: the directory is the agent's, so everything after opening
    /// it is relative to the held descriptor; the partial file has a name
    /// nobody can predict and is created new, never following a link and
    /// never opening what is already there (a FIFO planted at its name
    /// cannot block the thread, and a link cannot redirect the write).
    /// Re-audit R3: the copies directory is opened from its parent (the
    /// agent's home) without following a link, so a link planted in its
    /// place is refused.
    ///
    /// What this does not do is keep the agent from changing its own copy:
    /// this thread writes with the agent's uid, so everything it writes, the
    /// partial file before its rename included, is the agent's to change. A
    /// staging directory the agent cannot write would need a writer that is
    /// not the agent, which is what running this thread as the agent avoids.
    /// The copy is the agent's own file, never evidence the deck reads back.
    fn copy(&mut self, msg: &str, text: &str) -> std::io::Result<()> {
        use std::io::Write as _;
        use std::os::unix::fs::DirBuilderExt as _;
        if let Some(why) = &self.failed {
            return Err(std::io::Error::other(why.clone()));
        }
        let Some(dir) = self.copies.clone() else {
            return Err(std::io::Error::other("the host keeps no copies"));
        };
        let (Some(home), Some(leaf)) = (dir.parent(), dir.file_name()) else {
            return Err(std::io::Error::other("the copies directory has no parent"));
        };
        let name = copy_name(msg).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad message id")
        })?;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(home)?;
        let held =
            crate::platform::trusted_dir::TrustedDir::anchor(home)?.subdir_owner_only(leaf)?;
        let partial = format!(".{name}.{}.partial", crate::agent_link::random_hex(8)?);
        let mut file = held.create_new_owner_only(&partial)?;
        let written = file
            .write_all(text.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        if let Err(error) = written.and_then(|()| held.rename(&partial, &name)) {
            let _ = held.remove_file(&partial);
            return Err(error);
        }
        self.written.retain(|kept| *kept != name);
        self.written.push_back(name);
        while self.written.len() > MAX_COPIES {
            if let Some(old) = self.written.pop_front() {
                let _ = held.remove_file(&old);
            }
        }
        Ok(())
    }

    /// [`Self::flush`] each generation: whether every one sent everything.
    fn flush_all(&mut self) -> bool {
        let gens: Vec<u32> = self.gens.keys().copied().collect();
        let mut drained = true;
        for generation in gens {
            drained &= self.flush(generation);
        }
        drained
    }

    /// Scan `generation`'s spool, send each record not sent yet, then
    /// answer each sync a whole scan since its arrival covers.
    ///
    /// Review NB1: the records waiting in the link's log weigh at most
    /// [`Self::mail_cap`]. With too little room left under it for one more
    /// record ([`MAIL_WEIGHT`], review SF-R2-2) nothing is scanned; a scan
    /// that meets a record past it leaves the record unsent (and unremembered,
    /// so the next scan finds it again), stops, and answers no sync.
    ///
    /// Whether it sent everything: the last scan it made ended, met no
    /// error, and left no record unsent (review R4-7). A generation with no
    /// spool to scan has nothing to send.
    fn flush(&mut self, generation: u32) -> bool {
        let waiting = self.link.with_out(|out| out.record_bytes());
        let Some(gen_room) = self.gens.get_mut(&generation) else {
            return true;
        };
        let Some(scanner) = gen_room.scanner.as_mut() else {
            return true;
        };
        if self.mail_cap.saturating_sub(waiting) < MAIL_WEIGHT {
            tracing::debug!(
                waiting,
                "agent host: the daemon has not acknowledged the records sent; scanning waits"
            );
            return false;
        }
        let mut found = Collect {
            sent: &mut gen_room.sent,
            new: Vec::new(),
            room: self.mail_cap.saturating_sub(waiting),
            withheld: false,
        };
        let mut passes = 0;
        // Whether the last pass ended a scan that sent everything.
        let mut drained;
        loop {
            let pass = scanner.pass(&mut found);
            passes += 1;
            gen_room.withheld |= found.withheld;
            if pass.ended {
                gen_room.cycles += 1;
                gen_room.at_boundary = true;
                let withheld = std::mem::take(&mut gen_room.withheld);
                drained = pass.complete && !withheld;
                if drained {
                    gen_room.last_clean = Some(gen_room.cycles);
                } else {
                    tracing::debug!(
                        error = pass.error.as_deref().unwrap_or("none"),
                        withheld,
                        "agent host: a scan of the receipt spool met an error or left a record unsent; no sync is answered by it"
                    );
                    // Review NN2: a scan that met an error, or had no room,
                    // is not repeated in this flush; the next one tries
                    // again.
                    break;
                }
                let wanted = gen_room
                    .pending
                    .iter()
                    .map(|(_, target)| *target)
                    .max()
                    .unwrap_or(0);
                if gen_room.last_clean.unwrap_or(0) >= wanted || passes >= PASSES_PER_FLUSH {
                    break;
                }
            } else {
                gen_room.at_boundary = false;
                drained = false;
                if found.withheld || passes >= PASSES_PER_FLUSH {
                    break;
                }
            }
        }
        for body in found.new {
            let _ = self.link.push(Sequenced::Mail(Mail::Record {
                generation,
                msg: body.msg,
                a: body.a,
                e: body.e,
                stage: body.stage,
                cap: body.cap,
            }));
        }
        // Audit M2: only a scan that ended without an error, and started
        // after the sync came, answers it.
        let clean = gen_room.last_clean;
        let pending = std::mem::take(&mut gen_room.pending);
        let (done, waiting): (Vec<_>, Vec<_>) = pending
            .into_iter()
            .partition(|(_, target)| clean.is_some_and(|clean| clean >= *target));
        gen_room.pending = waiting;
        for (n, _) in done {
            let _ = self
                .link
                .push(Sequenced::Mail(Mail::Synced { generation, n }));
        }
        drained
    }
}

/// How many records one generation remembers having sent (audit H2): an
/// agent can publish records for attempts the deck never issued, which the
/// daemon drops, and this keeps remembering them from growing the host. Past
/// it the oldest is forgotten, and a forgotten record that is still in the
/// spool is sent again, which the daemon takes as the duplicate it is.
pub(crate) const MAX_SENT: usize = 4096;

/// The records sent, in the order they went.
#[derive(Default)]
pub(crate) struct Sent {
    keys: HashSet<RecordKey>,
    order: std::collections::VecDeque<RecordKey>,
}

impl Sent {
    fn contains(&self, key: &RecordKey) -> bool {
        self.keys.contains(key)
    }

    /// Remember `key`; whether it is new.
    fn insert(&mut self, key: RecordKey) -> bool {
        if !self.keys.insert(key.clone()) {
            return false;
        }
        self.order.push_back(key);
        while self.order.len() > MAX_SENT {
            if let Some(old) = self.order.pop_front() {
                self.keys.remove(&old);
            }
        }
        true
    }

    fn forget_attempt(&mut self, msg: &str, a: u32, e: u32) {
        let gone = |key: &RecordKey| key.msg == msg && key.a == a && key.e == e;
        self.keys.retain(|key| !gone(key));
        self.order.retain(|key| !gone(key));
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.keys.len()
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

/// A scan's "store": every record not sent yet is new. Whether the daemon
/// issued its attempt is the daemon's to check ([`crate::agent_link::mail`]):
/// an attempt a one-shot `inbox fetch` took has caps the host never saw.
struct Collect<'a> {
    sent: &'a mut Sent,
    new: Vec<RecordBody>,
    /// What the records not sent yet may still weigh (review NB1).
    room: usize,
    /// A record found did not fit in `room`, and was left unsent.
    withheld: bool,
}

/// What one record weighs in the link's log.
fn record_weight(body: &RecordBody) -> usize {
    Sequenced::Mail(Mail::Record {
        generation: 0,
        msg: body.msg.clone(),
        a: body.a,
        e: body.e,
        stage: body.stage,
        cap: body.cap.clone(),
    })
    .weight()
}

impl Admit for Collect<'_> {
    fn admitted(&mut self, key: &RecordKey) -> bool {
        self.sent.contains(key)
    }

    fn admit(&mut self, body: &RecordBody) -> Admission {
        if self.sent.contains(&body.key()) {
            return Admission::Duplicate;
        }
        let weight = record_weight(body);
        if self.withheld || weight > self.room {
            // Not remembered as sent: the next scan with room sends it.
            self.withheld = true;
            return Admission::NotIssued;
        }
        self.room -= weight;
        self.sent.insert(body.key());
        self.new.push(body.clone());
        Admission::Admitted
    }

    fn check(&mut self, body: &RecordBody) -> Admission {
        if self.sent.contains(&body.key()) {
            Admission::Duplicate
        } else {
            Admission::Admitted
        }
    }
}

/// Take `agent_uid` for this thread alone, when the host runs as root with
/// one; nothing otherwise. The thread keeps it: call it only on a thread of
/// its own.
pub(crate) fn become_agent(agent_uid: Option<u32>) -> Result<(), String> {
    let Some(uid) = agent_uid else {
        return Ok(());
    };
    // SAFETY: `geteuid(2)` has no preconditions.
    if unsafe { libc::geteuid() } == uid {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        // The raw system calls change this thread's credentials only; the
        // libc wrappers would change every thread's. Groups first, while
        // the thread may still change them; the agent's group is its uid,
        // as `setpriv --regid` makes it.
        // SAFETY: each call takes only integers (and a null list), and
        // changes nothing but this thread's credentials.
        let calls = unsafe {
            [
                libc::syscall(libc::SYS_setgroups, 0usize, std::ptr::null::<libc::gid_t>()),
                libc::syscall(libc::SYS_setresgid, uid, uid, uid),
                libc::syscall(libc::SYS_setresuid, uid, uid, uid),
            ]
        };
        if calls.iter().any(|rc| *rc != 0) {
            return Err(format!(
                "cannot take uid {uid}: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(format!("this platform cannot run one thread as uid {uid}"))
    }
}

/// Who opened a hook connection: the peer `fd` names, and its ancestry up
/// to the first process with no parent to follow, as this host's process
/// table reads them now. `root` is the running agent's own process.
/// `None` when no peer can be read: on macOS that includes a peer that has
/// already closed its end, whose pid `LOCAL_PEERPID` no longer gives.
/// Read as `agent_uid`, whose processes they are ([`super::procs::as_agent`]).
pub fn peer_evidence(
    fd: std::os::fd::RawFd,
    root: Option<u32>,
    agent_uid: Option<u32>,
) -> Option<Mail> {
    let pid = crate::platform::peercred::peer_pid_raw(fd).ok()?;
    super::procs::as_agent(agent_uid, move || evidence_of(pid, root))?
}

/// [`peer_evidence`] of the peer `pid`.
fn evidence_of(pid: u32, root: Option<u32>) -> Option<Mail> {
    let mut chain = Vec::new();
    let mut current = pid;
    for _ in 0..MAX_CHAIN {
        let Some(ppid) = crate::platform::proc::parent_pid_of(current) else {
            break;
        };
        chain.push(PeerProc {
            pid: current,
            ppid,
            exe: crate::platform::proc::executable_of(current)
                .map(|p| p.to_string_lossy().into_owned()),
            start_ticks: super::procs::start_ticks_of(current),
            opencode_server: crate::opencode_mode::is_private_server(current),
        });
        if ppid <= 1 || ppid == current {
            break;
        }
        current = ppid;
    }
    if chain.is_empty() {
        return None;
    }
    Some(Mail::Peer {
        conn: 0,
        root,
        chain,
        nested: Some(crate::daemon::prompt_from_nested_agent(
            pid,
            root,
            crate::platform::proc::parent_pid_of,
            crate::platform::proc::executable_of,
            crate::opencode_mode::arguments_of,
        )),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_link::log::Bound;
    use crate::inbox_receipt::RecordStage;
    use spec::spec;

    /// Scenario: The pane's Claude Code is npm's, a script on node, and runs another one, on real processes. Its script is node's first argument, then comes after sixteen options, then has a path longer than 256 characters. A prompt of the inner one is told from the outer one's own, by the deck's check of its own machine and in what the host of a sandbox sends.
    #[cfg(target_os = "linux")]
    #[spec("substrate/mail/021")]
    #[test]
    fn mail_021_a_nested_agent_is_told_on_a_machine_and_in_a_sandbox() {
        use crate::platform::proc::{executable_of, parent_pid_of};
        use crate::test_isolation::write_script;
        use std::io::{BufRead as _, BufReader};
        let dir = crate::test_temp::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        for name in ["node", "claude"] {
            std::fs::copy("/bin/sh", at(name)).unwrap();
        }
        let hook = "sleep 60 & echo $!\n";
        write_script(at("inner"), format!("{hook}wait\n")).unwrap();
        let long = "x".repeat(200);
        for (options, folder) in [
            (0, "a".into()),
            (17, "b".into()),
            (0, format!("{long}/{long}")),
        ] {
            let folder = at(&folder).join("claude-code");
            std::fs::create_dir_all(&folder).unwrap();
            let script = folder.join("cli.js");
            let (claude, inner) = (at("claude"), at("inner"));
            let runs = format!("{hook}'{}' '{}'\nwait\n", claude.display(), inner.display());
            write_script(&script, runs).unwrap();
            let mut outer = std::process::Command::new(at("node"))
                .args(std::iter::repeat_n("-u", options))
                .arg(&script)
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let root = Some(outer.id());
            let mut hooks = BufReader::new(outer.stdout.take().unwrap()).lines();
            let mut next = || hooks.next().unwrap().unwrap().parse::<u32>().unwrap();
            let (own, nested) = (next(), next());
            let read = [(own, false), (nested, true)].map(|(hook, expected)| {
                let arguments = crate::opencode_mode::arguments_of;
                let local = crate::daemon::prompt_from_nested_agent(
                    hook,
                    root,
                    parent_pid_of,
                    executable_of,
                    arguments,
                );
                let Some(Mail::Peer { nested, .. }) = evidence_of(hook, root) else {
                    panic!("no evidence of {hook}");
                };
                (local, nested, expected)
            });
            for hook in [own, nested] {
                // SAFETY: the `sleep`s this test's own processes started.
                unsafe { libc::kill(hook as libc::pid_t, libc::SIGKILL) };
            }
            let _ = outer.wait();
            for (local, sandbox, expected) in read {
                assert_eq!((local, sandbox), (expected, Some(expected)), "{script:?}");
            }
        }
    }

    /// Scenario: In a sandbox, run a program named `opencode` with the arguments of OpenCode's private server, once with sockets for its input and output, as OpenCode gives its server, and once without. What the host tells the deck of who opened a connection says so of the first alone.
    #[cfg(target_os = "linux")]
    #[spec("substrate/mail/024")]
    #[test]
    fn mail_024_the_host_says_which_process_is_opencodes_private_server() {
        use std::process::Stdio;
        let dir = crate::test_temp::tempdir().unwrap();
        let program = dir.path().join("opencode");
        std::fs::copy("/bin/sh", &program).unwrap();
        crate::test_isolation::write_script(dir.path().join("serve"), "exec 3>&-; read x\n")
            .unwrap();
        let (_ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let socket = || Stdio::from(std::os::fd::OwnedFd::from(theirs.try_clone().unwrap()));
        for (stdin, stdout, server) in [
            (socket(), socket(), true),
            (Stdio::piped(), Stdio::piped(), false),
        ] {
            let mut child = std::process::Command::new(&program)
                .args(["serve", "--stdio"])
                .current_dir(dir.path())
                .stdin(stdin)
                .stdout(stdout)
                .spawn()
                .unwrap();
            let evidence = evidence_of(child.id(), None);
            let _ = child.kill();
            let _ = child.wait();
            let Some(Mail::Peer { chain, .. }) = evidence else {
                panic!("no evidence");
            };
            let said: Vec<bool> = chain.iter().map(|p| p.opencode_server).collect();
            assert_eq!(said[0], server, "{chain:?}");
            assert!(!said[1..].contains(&true), "{chain:?}");
        }
    }

    fn mails(link: &LinkEnd) -> Vec<Mail> {
        link.with_out(|out| {
            out.after(0)
                .filter_map(|(_, body)| match body {
                    Sequenced::Mail(m) => Some(m.clone()),
                    _ => None,
                })
                .collect()
        })
    }

    /// The daemon's caps and revoke reach the spool the agent's receivers
    /// read; a record the agent publishes goes back once, and a sync is
    /// answered only after the records it covers.
    #[tokio::test]
    async fn caps_go_in_records_come_out_once_and_a_sync_follows_them() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let link = Arc::new(LinkEnd::new(Bound::HOST));
        let room = Mailroom::start(Arc::clone(&link), base, None, None);
        let instance = room
            .open(1, "worker".into(), "agent-1".into())
            .await
            .expect("a spool");
        let caps = AttemptCaps {
            handed: Cap([7; 16]),
            commit: Cap([9; 16]),
        };
        room.apply(Mail::Caps {
            generation: 1,
            msg: "m-1".into(),
            a: 1,
            e: 1,
            handed: caps.handed.hex(),
            commit: caps.commit.hex(),
        })
        .await;
        // The agent's side, as its receivers open it.
        let agent = crate::inbox_oneshot::open_pinned(&instance, "worker", "agent-1").unwrap();
        let read = match agent.read_caps_checked("m-1", 1, 1) {
            crate::inbox_receipt::CapsLookup::Found(found) => found,
            other => panic!("caps: {other:?}"),
        };
        assert_eq!(read.commit.hex(), caps.commit.hex());
        room.apply(Mail::Revoke {
            generation: 1,
            msg: "m-1".into(),
            a: 1,
            e: 1,
        })
        .await;
        assert!(agent.revoked("m-1", 1, 1));
        let key = RecordKey {
            msg: "m-1".into(),
            a: 1,
            e: 1,
            stage: RecordStage::Committed,
        };
        agent.publish(&key, &caps.commit).unwrap();
        room.apply(Mail::Sync {
            generation: 1,
            n: 4,
        })
        .await;
        room.flush().await;
        let sent = mails(&link);
        let records: Vec<&Mail> = sent
            .iter()
            .filter(|m| matches!(m, Mail::Record { .. }))
            .collect();
        assert_eq!(records.len(), 1, "{sent:?}");
        let record_at = sent
            .iter()
            .position(|m| matches!(m, Mail::Record { .. }))
            .unwrap();
        let synced_at = sent
            .iter()
            .position(|m| matches!(m, Mail::Synced { n: 4, .. }))
            .expect("the sync is answered");
        assert!(record_at < synced_at, "{sent:?}");
        match records[0] {
            Mail::Record { cap, stage, .. } => {
                assert_eq!(cap, &caps.commit.hex());
                assert_eq!(*stage, RecordStage::Committed);
            }
            _ => unreachable!(),
        }
    }

    /// A long message's copy is kept whole, owner-only, under its name in
    /// the copies directory, for a generation the host runs; one for
    /// another generation or with an id that is not the deck's is not
    /// written; past [`MAX_COPIES`] the oldest goes.
    #[tokio::test]
    async fn a_copy_is_kept_owner_only_and_the_oldest_goes() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let copies = base.join("home/.dot-agent-deck");
        let link = Arc::new(LinkEnd::new(Bound::HOST));
        let room = Mailroom::start(Arc::clone(&link), base.clone(), Some(copies.clone()), None);
        room.open(1, "worker".into(), "agent-1".into())
            .await
            .expect("a spool");
        let copy = |generation, msg: &str, text: &str| Mail::Copy {
            generation,
            msg: msg.into(),
            text: text.into(),
        };
        room.apply(copy(2, "m-other", "not this one")).await;
        room.apply(copy(1, "../escape", "nor this")).await;
        assert!(!copies.join("inbox-message-m-other.md").exists());
        room.apply(copy(1, "m-first", "the whole message")).await;
        let first = copies.join("inbox-message-m-first.md");
        assert_eq!(
            std::fs::read_to_string(&first).unwrap(),
            "the whole message"
        );
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&first), 0o600);
        assert_eq!(mode(&copies), 0o700);
        for n in 0..MAX_COPIES {
            room.apply(copy(1, &format!("m-{n}"), "more")).await;
        }
        assert!(!first.exists(), "the oldest copy goes past the bound");
        assert!(
            copies
                .join(format!("inbox-message-m-{}.md", MAX_COPIES - 1))
                .exists()
        );
        let names: Vec<_> = std::fs::read_dir(&copies)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names.len(), MAX_COPIES, "{names:?}");
    }

    /// A sync for a generation the host keeps nothing of is answered at
    /// once.
    #[tokio::test]
    async fn a_sync_for_an_unknown_generation_is_answered() {
        let dir = tempfile::tempdir().unwrap();
        let link = Arc::new(LinkEnd::new(Bound::HOST));
        let room = Mailroom::start(Arc::clone(&link), dir.path().to_path_buf(), None, None);
        room.apply(Mail::Sync {
            generation: 9,
            n: 1,
        })
        .await;
        assert!(matches!(
            mails(&link).as_slice(),
            [Mail::Synced {
                generation: 9,
                n: 1
            }]
        ));
    }

    /// The room of `generation` with attempt `m-1`/1/1 issued on `caps`,
    /// and the agent's own handle on its spool.
    async fn issued_room(
        base: &std::path::Path,
        copies: Option<PathBuf>,
        caps: &AttemptCaps,
    ) -> (
        Arc<LinkEnd>,
        Mailroom,
        crate::inbox_receipt::GenerationSpool,
    ) {
        let link = Arc::new(LinkEnd::new(Bound::HOST));
        let room = Mailroom::start(Arc::clone(&link), base.to_path_buf(), copies, None);
        let instance = room
            .open(1, "worker".into(), "agent-1".into())
            .await
            .expect("a spool");
        room.apply(Mail::Caps {
            generation: 1,
            msg: "m-1".into(),
            a: 1,
            e: 1,
            handed: caps.handed.hex(),
            commit: caps.commit.hex(),
        })
        .await;
        let agent = crate::inbox_oneshot::open_pinned(&instance, "worker", "agent-1").unwrap();
        (link, room, agent)
    }

    fn test_caps() -> AttemptCaps {
        AttemptCaps {
            handed: Cap([7; 16]),
            commit: Cap([9; 16]),
        }
    }

    fn committed(msg: &str) -> RecordKey {
        RecordKey {
            msg: msg.into(),
            a: 1,
            e: 1,
            stage: RecordStage::Committed,
        }
    }

    fn records(link: &LinkEnd) -> Vec<String> {
        mails(link)
            .into_iter()
            .filter_map(|m| match m {
                Mail::Record { msg, .. } => Some(msg),
                _ => None,
            })
            .collect()
    }

    /// Scenario: An agent in Substrate publishes a record for an attempt whose caps a one-shot `inbox fetch` received on its own connection, which the host never saw, and the host is made to remember more records than its bound. The record still goes to the daemon (the daemon checks it against what it issued), and the host remembers no more than its bound.
    #[spec("substrate/mail/007")]
    #[tokio::test]
    async fn mail_007_records_go_to_the_daemon_and_the_host_remembers_a_bounded_number() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let caps = test_caps();
        let (link, room, agent) = issued_room(&base, None, &caps).await;
        agent
            .publish(&committed("m-fetched"), &Cap([1; 16]))
            .unwrap();
        room.flush().await;
        assert_eq!(
            records(&link),
            vec!["m-fetched".to_string()],
            "{:?}",
            mails(&link)
        );
        let mut sent = Sent::default();
        for n in 0..MAX_SENT + 10 {
            assert!(sent.insert(committed(&format!("m-{n}"))));
        }
        assert_eq!(sent.len(), MAX_SENT);
        assert!(!sent.contains(&committed("m-0")), "the oldest is forgotten");
        assert!(sent.contains(&committed(&format!("m-{}", MAX_SENT + 9))));
        assert!(!sent.insert(committed(&format!("m-{}", MAX_SENT + 9))));
        sent.forget_attempt(&format!("m-{}", MAX_SENT + 9), 1, 1);
        assert!(!sent.is_empty());
        assert_eq!(sent.len(), MAX_SENT - 1);
    }

    /// Scenario: The daemon asks an agent host whether it has sent every record (a sync) while one record file in the spool cannot be read. The host does not answer the sync, since an answer would tell the daemon the unreadable record is absent; it answers once a scan reads the spool cleanly.
    #[spec("substrate/mail/008")]
    #[tokio::test]
    async fn mail_008_a_scan_that_met_an_error_does_not_answer_a_sync() {
        use std::os::unix::fs::PermissionsExt as _;
        // SAFETY: `geteuid(2)` has no preconditions.
        if unsafe { libc::geteuid() } == 0 {
            eprintln!("SKIP: root reads a mode-000 file");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let caps = test_caps();
        let (link, room, agent) = issued_room(&base, None, &caps).await;
        let key = committed("m-1");
        agent.publish(&key, &caps.commit).unwrap();
        let file = walkdir_find(&base, &key.file_name()).expect("the record file");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        room.apply(Mail::Sync {
            generation: 1,
            n: 3,
        })
        .await;
        room.flush().await;
        let answered = |link: &LinkEnd| {
            mails(link)
                .iter()
                .any(|m| matches!(m, Mail::Synced { n: 3, .. }))
        };
        assert!(!answered(&link), "{:?}", mails(&link));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        room.flush().await;
        assert!(answered(&link), "{:?}", mails(&link));
        assert_eq!(records(&link), vec!["m-1".to_string()]);
    }

    fn walkdir_find(dir: &std::path::Path, name: &str) -> Option<PathBuf> {
        for entry in std::fs::read_dir(dir).ok()? {
            let entry = entry.ok()?;
            let path = entry.path();
            if entry.file_name() == name {
                return Some(path);
            }
            if entry.file_type().ok()?.is_dir()
                && let Some(found) = walkdir_find(&path, name)
            {
                return Some(found);
            }
        }
        None
    }

    /// Scenario: An agent in Substrate publishes a receipt record and its generation is replaced before the host's next periodic scan. The record still reaches the daemon, sent before the old generation's spool is removed.
    #[spec("substrate/mail/009")]
    #[tokio::test]
    async fn mail_009_a_closing_generation_sends_its_records_first() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let caps = test_caps();
        let (link, room, agent) = issued_room(&base, None, &caps).await;
        agent.publish(&committed("m-1"), &caps.commit).unwrap();
        room.open(2, "worker".into(), "agent-1".into())
            .await
            .expect("the next generation's spool");
        let sent = mails(&link);
        assert!(
            sent.iter()
                .any(|m| matches!(m, Mail::Record { generation: 1, msg, .. } if msg == "m-1")),
            "{sent:?}"
        );
    }

    /// Scenario: An agent plants a link where the host would write a long message's copy part-way, pointing at a file outside its copies directory. The host writes the copy without following it: the outside file is unchanged, and the copy is in place.
    #[spec("substrate/mail/010")]
    #[tokio::test]
    async fn mail_010_a_planted_link_does_not_redirect_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let copies = base.join("home/.dot-agent-deck");
        std::fs::create_dir_all(&copies).unwrap();
        let outside = base.join("outside");
        std::fs::write(&outside, "keep me").unwrap();
        let name = copy_name("m-x").unwrap();
        std::os::unix::fs::symlink(&outside, copies.join(format!(".{name}.partial"))).unwrap();
        let link = Arc::new(LinkEnd::new(Bound::HOST));
        let room = Mailroom::start(Arc::clone(&link), base.clone(), Some(copies.clone()), None);
        room.open(1, "worker".into(), "agent-1".into())
            .await
            .expect("a spool");
        room.apply(Mail::Copy {
            generation: 1,
            msg: "m-x".into(),
            text: "the whole message".into(),
        })
        .await;
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep me");
        assert_eq!(
            std::fs::read_to_string(copies.join(&name)).unwrap(),
            "the whole message"
        );
    }

    /// Scenario: The deck sends the host a long message's copy for a running generation, then one for a message whose id is not the deck's, which cannot be written. The host tells the deck the first copy is there and the second is not, each after it tried.
    #[spec("substrate/mail/015")]
    #[tokio::test]
    async fn mail_015_the_host_says_whether_it_kept_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let copies = base.join("home/.dot-agent-deck");
        let link = Arc::new(LinkEnd::new(Bound::HOST));
        let room = Mailroom::start(Arc::clone(&link), base.clone(), Some(copies.clone()), None);
        room.open(1, "worker".into(), "agent-1".into())
            .await
            .expect("a spool");
        for msg in ["m-ok", "m/../bad"] {
            room.apply(Mail::Copy {
                generation: 1,
                msg: msg.into(),
                text: "the whole message".into(),
            })
            .await;
        }
        let told: Vec<Mail> = link.with_out(|out| {
            out.after(0)
                .filter_map(|(_, body)| match body {
                    Sequenced::Mail(mail @ Mail::Copied { .. }) => Some(mail.clone()),
                    _ => None,
                })
                .collect()
        });
        assert_eq!(
            told,
            vec![
                Mail::Copied {
                    generation: 1,
                    msg: "m-ok".into(),
                    ok: true,
                },
                Mail::Copied {
                    generation: 1,
                    msg: "m/../bad".into(),
                    ok: false,
                },
            ]
        );
        assert_eq!(
            std::fs::read_to_string(copies.join(copy_name("m-ok").unwrap())).unwrap(),
            "the whole message"
        );
    }

    /// Scenario: An agent in Substrate fills its receipt spool with many forged records while the daemon acknowledges nothing (the link is cut), under a bound of a whole number of records and under one that is not. The host keeps no more than its bound of records waiting for the daemon, however many scans pass, stops scanning once less than one record's room is left, and answers no sync while a record is left unsent; once the daemon acknowledges, the rest go and the sync is answered after them. A host started for production keeps its records under `HOST_MAIL_BYTES`, which leaves the log room for connections and output.
    #[spec("substrate/mail/012")]
    #[tokio::test]
    async fn mail_012_records_waiting_for_the_daemon_stay_under_the_bound() {
        assert_eq!(
            Sequenced::Mail(Mail::Record {
                generation: 1,
                msg: "m-00".into(),
                a: 1,
                e: 1,
                stage: RecordStage::Committed,
                cap: Cap([1; 16]).hex(),
            })
            .weight(),
            MAIL_WEIGHT
        );
        // A whole number of records, and the same with room left over that
        // fits none (the production bound is not a multiple either).
        for cap in [MAIL_WEIGHT * 5, MAIL_WEIGHT * 5 + MAIL_WEIGHT / 3] {
            records_stay_under(cap).await;
        }
        // The production wiring: `Mailroom::start` keeps records under
        // `HOST_MAIL_BYTES`, and that bound leaves the host's log room for the
        // connections' bytes and the agent's output.
        let dir = tempfile::tempdir().unwrap();
        let link = Arc::new(LinkEnd::new(Bound::HOST));
        let room = Mailroom::start(link, dir.path().canonicalize().unwrap(), None, None);
        assert_eq!(room.call(|r| r.mail_cap).await, Some(HOST_MAIL_BYTES));
        let shared = HOST_MAIL_BYTES
            .checked_add(crate::agent_link::log::HOST_CONN_BYTES)
            .expect("the bounds add up");
        assert!(
            shared < crate::agent_link::log::HOST_LOG_BYTES,
            "records and connections may fill {shared} of the host log's {} bytes",
            crate::agent_link::log::HOST_LOG_BYTES
        );
        const { assert!(HOST_MAIL_BYTES >= MAIL_WEIGHT * 1024, "room for records") };
    }

    /// Scenario: An agent publishes five receipt records and exits while the daemon has not acknowledged earlier mail, so the host's log has room for two records. The exit's drain of the records says it did not send them all, rather than that it did; once the daemon acknowledges what was sent, later drains send the rest and say so.
    #[spec("substrate/mail/019")]
    #[tokio::test(flavor = "multi_thread")]
    async fn mail_019_an_exit_drain_that_left_records_unsent_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let link = Arc::new(LinkEnd::new(Bound::HOST));
        let room = Mailroom::start_capped(Arc::clone(&link), base, None, None, MAIL_WEIGHT * 2);
        let instance = room
            .open(1, "worker".into(), "agent-1".into())
            .await
            .expect("a spool");
        let drain = |room: &Mailroom| {
            tokio::task::block_in_place(|| room.flush_blocking(Duration::from_secs(5)))
        };
        assert!(drain(&room), "nothing published, nothing left unsent");
        let agent = crate::inbox_oneshot::open_pinned(&instance, "worker", "agent-1").unwrap();
        for n in 0..5 {
            agent
                .publish(&committed(&format!("m-{n}")), &Cap([1; 16]))
                .unwrap();
        }
        assert!(
            !drain(&room),
            "a drain with room for two of five records did not send them all"
        );
        let mut seen = std::collections::BTreeSet::new();
        let mut drained = false;
        for _ in 0..10 {
            seen.extend(records(&link));
            link.ack_for_test(link.out_range().1);
            if drain(&room) {
                drained = true;
                break;
            }
        }
        seen.extend(records(&link));
        assert!(drained, "the drain says so once every record went");
        assert_eq!(seen.len(), 5, "{seen:?}");
    }

    /// [`mail_012_records_waiting_for_the_daemon_stay_under_the_bound`]
    /// under the bound `cap`.
    async fn records_stay_under(cap: usize) {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let link = Arc::new(LinkEnd::new(Bound::HOST));
        let room = Mailroom::start_capped(Arc::clone(&link), base, None, None, cap);
        let instance = room
            .open(1, "worker".into(), "agent-1".into())
            .await
            .expect("a spool");
        let agent = crate::inbox_oneshot::open_pinned(&instance, "worker", "agent-1").unwrap();
        let forged = 23;
        for n in 0..forged {
            agent
                .publish(&committed(&format!("m-{n:02}")), &Cap([1; 16]))
                .unwrap();
        }
        room.apply(Mail::Sync {
            generation: 1,
            n: 7,
        })
        .await;
        let answered = |link: &LinkEnd| {
            mails(link)
                .iter()
                .any(|m| matches!(m, Mail::Synced { n: 7, .. }))
        };
        room.flush().await;
        let scanned = room.call(|r| r.gens.get(&1).map(|g| g.cycles)).await;
        for _ in 0..10 {
            room.flush().await;
            let waiting = link.with_out(|out| out.record_bytes());
            assert!(waiting <= cap, "{cap}: {waiting} > {cap}");
        }
        assert_eq!(records(&link).len(), 5, "{cap}: {:?}", records(&link));
        assert_eq!(
            room.call(|r| r.gens.get(&1).map(|g| g.cycles)).await,
            scanned,
            "{cap}: the spool was scanned again with no room for a record"
        );
        assert!(!answered(&link), "{cap}: a sync passed records left unsent");
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..20 {
            seen.extend(records(&link));
            if answered(&link) {
                break;
            }
            link.ack_for_test(link.out_range().1);
            room.flush().await;
            assert!(link.with_out(|out| out.record_bytes()) <= cap);
        }
        seen.extend(records(&link));
        assert!(
            answered(&link),
            "{cap}: the sync is answered once everything went"
        );
        assert_eq!(seen.len(), forged, "{cap}: {seen:?}");
    }

    /// Scenario: An agent replaces its copies directory with a link to another directory it owns, then the deck sends a long message's copy. The host does not follow the link: nothing is written in the linked directory, and the copy is refused rather than kept there.
    #[spec("substrate/mail/013")]
    #[tokio::test]
    async fn mail_013_a_linked_copies_directory_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let home = base.join("home");
        let elsewhere = base.join("elsewhere");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        let copies = home.join(".dot-agent-deck");
        std::os::unix::fs::symlink(&elsewhere, &copies).unwrap();
        let link = Arc::new(LinkEnd::new(Bound::HOST));
        let room = Mailroom::start(Arc::clone(&link), base.clone(), Some(copies.clone()), None);
        room.open(1, "worker".into(), "agent-1".into())
            .await
            .expect("a spool");
        room.apply(Mail::Copy {
            generation: 1,
            msg: "m-linked".into(),
            text: "the whole message".into(),
        })
        .await;
        let written: Vec<_> = std::fs::read_dir(&elsewhere)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(written.is_empty(), "the link was followed: {written:?}");
    }
}
