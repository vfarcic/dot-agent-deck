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
//!   the record reaches the daemon first), every [`FLUSH_EVERY`], and for a
//!   [`Mail::Sync`], whose [`Mail::Synced`] follows only a whole scan of the
//!   spool that started after the sync arrived.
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

use crate::agent_link::frame::{Mail, PeerProc, Sequenced};
use crate::agent_link::mail::{MAX_COPIES, copy_name};
use crate::agent_link::session::LinkEnd;
use crate::inbox_receipt::{
    Admission, Admit, AttemptCaps, Cap, GenerationSpool, RecordBody, RecordKey, RecordScanner,
    Spool,
};

/// How often the host sends records the agent published that nothing else
/// sent yet.
pub const FLUSH_EVERY: Duration = Duration::from_millis(250);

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
    /// The copies written, oldest first.
    written: std::collections::VecDeque<PathBuf>,
}

struct GenRoom {
    pane: String,
    agent: String,
    spool: GenerationSpool,
    scanner: Option<RecordScanner>,
    /// Records already sent, so each goes once.
    sent: HashSet<RecordKey>,
    /// Whole scans this generation's spool has had.
    cycles: u64,
    /// Whether the scanner is between scans (the next pass starts one).
    at_boundary: bool,
    /// Syncs to answer, each once a scan has ended whose start followed it.
    pending: Vec<(u32, u64)>,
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
                sent: HashSet::new(),
                cycles: 0,
                at_boundary: true,
                pending: Vec::new(),
            },
        );
        Some(spool.instance_path())
    }

    fn close(&mut self, generation: u32) {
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
                    gen_room
                        .sent
                        .retain(|key| !(key.msg == msg && key.a == a && key.e == e));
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
                if !self.gens.contains_key(&generation) {
                    return;
                }
                if let Err(error) = self.copy(&msg, &text) {
                    tracing::warn!(%error, "agent host: could not keep a long message's copy");
                }
            }
            Mail::Record { .. } | Mail::Peer { .. } | Mail::Synced { .. } => {
                tracing::warn!("agent host: the daemon sent mail only the host sends");
            }
        }
    }

    /// Keep `text` as message `msg`'s copy: written whole beside its name
    /// and renamed onto it, owner-only, in an owner-only directory.
    fn copy(&mut self, msg: &str, text: &str) -> std::io::Result<()> {
        use std::io::Write as _;
        use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
        if let Some(why) = &self.failed {
            return Err(std::io::Error::other(why.clone()));
        }
        let Some(dir) = self.copies.clone() else {
            return Err(std::io::Error::other("the host keeps no copies"));
        };
        let name = copy_name(msg).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad message id")
        })?;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        let path = dir.join(&name);
        let partial = dir.join(format!(".{name}.partial"));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&partial)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&partial, &path)?;
        self.written.retain(|kept| *kept != path);
        self.written.push_back(path);
        while self.written.len() > MAX_COPIES {
            if let Some(old) = self.written.pop_front() {
                let _ = std::fs::remove_file(old);
            }
        }
        Ok(())
    }

    fn flush_all(&mut self) {
        let gens: Vec<u32> = self.gens.keys().copied().collect();
        for generation in gens {
            self.flush(generation);
        }
    }

    /// Scan `generation`'s spool, send each record not sent yet, then
    /// answer each sync a whole scan since its arrival covers.
    fn flush(&mut self, generation: u32) {
        let Some(gen_room) = self.gens.get_mut(&generation) else {
            return;
        };
        let Some(scanner) = gen_room.scanner.as_mut() else {
            return;
        };
        let mut found = Collect {
            sent: &mut gen_room.sent,
            new: Vec::new(),
        };
        let mut passes = 0;
        loop {
            let pass = scanner.pass(&mut found);
            passes += 1;
            if pass.ended {
                gen_room.cycles += 1;
                gen_room.at_boundary = true;
                let wanted = gen_room
                    .pending
                    .iter()
                    .map(|(_, target)| *target)
                    .max()
                    .unwrap_or(0);
                if gen_room.cycles >= wanted || passes >= PASSES_PER_FLUSH {
                    break;
                }
            } else {
                gen_room.at_boundary = false;
                if passes >= PASSES_PER_FLUSH {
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
        let cycles = gen_room.cycles;
        let pending = std::mem::take(&mut gen_room.pending);
        let (done, waiting): (Vec<_>, Vec<_>) = pending
            .into_iter()
            .partition(|(_, target)| cycles >= *target);
        gen_room.pending = waiting;
        for (n, _) in done {
            let _ = self
                .link
                .push(Sequenced::Mail(Mail::Synced { generation, n }));
        }
    }
}

/// A scan's "store": every record not sent yet is new.
struct Collect<'a> {
    sent: &'a mut HashSet<RecordKey>,
    new: Vec<RecordBody>,
}

impl Admit for Collect<'_> {
    fn admitted(&mut self, key: &RecordKey) -> bool {
        self.sent.contains(key)
    }

    fn admit(&mut self, body: &RecordBody) -> Admission {
        if self.sent.insert(body.key()) {
            self.new.push(body.clone());
            Admission::Admitted
        } else {
            Admission::Duplicate
        }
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
/// one; nothing otherwise.
fn become_agent(agent_uid: Option<u32>) -> Result<(), String> {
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
pub fn peer_evidence(fd: std::os::fd::RawFd, root: Option<u32>) -> Option<Mail> {
    let pid = crate::platform::peercred::peer_pid_raw(fd).ok()?;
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_link::log::Bound;
    use crate::inbox_receipt::RecordStage;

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
}
