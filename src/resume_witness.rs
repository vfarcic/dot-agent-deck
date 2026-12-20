//! #2492: read a restore's store witness ([`crate::agent_registry::StoreWitness`]).
//!
//! A restored agent that reports nothing before its first prompt (Codex,
//! Antigravity) is confirmed by the line it writes, when it reopens the
//! conversation, into a file: the one Codex keeps that conversation in, or
//! the debug log Antigravity writes where the shim named (#2629). The
//! launch shim names that file and its length before it starts the agent
//! ([`crate::telemetry::shim::ack_witness`]); a [`WitnessWatch`] reads only
//! what is appended past that length, a bounded amount per poll, and answers
//! once a complete line says the agent opened the requested conversation,
//! or that it does not have it.
//!
//! The file is opened once, by a path whose name the agent's witness accepts
//! for that conversation, without following a link at its last component,
//! and only when it is a regular file owned by the daemon's user, and, for a
//! log the agent writes, one no other account can write and the very file the
//! shim prepared, by its device and inode. A file
//! shorter than the shim's mark was replaced or truncated since, and is not
//! read.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::agent_registry::StoreWitness;

/// The most bytes one [`WitnessWatch::poll`] reads.
const MAX_READ_PER_POLL: usize = 1024 * 1024;

/// The most bytes a watch reads in all: a confirmation comes in the first
/// record or few a resumed agent writes.
const MAX_READ_TOTAL: u64 = 64 * 1024 * 1024;

/// The longest line a watch looks at; a longer one is skipped whole.
const MAX_LINE: usize = 4 * 1024 * 1024;

/// What the shim recorded of a witness file before it started the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mark {
    /// The file's length: only what is past it is read.
    pub(crate) len: u64,
    /// The device and inode of the log the shim prepared, for a witness
    /// that is a log (#2629); `None` for an agent's own store.
    pub(crate) file: Option<(u64, u64)>,
}

impl From<u64> for Mark {
    fn from(len: u64) -> Mark {
        Mark { len, file: None }
    }
}

/// What one [`WitnessWatch::poll`] read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Witnessed {
    /// No complete line says either.
    Nothing,
    /// A line says the agent opened the conversation.
    Opened,
    /// A line says the agent does not have the conversation
    /// ([`StoreWitness::refutes`]).
    Lacks,
}

/// Reading one witness file past the shim's mark.
#[derive(Debug)]
pub(crate) struct WitnessWatch {
    file: File,
    read: u64,
    line: Vec<u8>,
    /// The current line grew past [`MAX_LINE`]: skip to its end.
    skipping: bool,
    /// The read buffer, allocated once and kept across polls.
    chunk: Vec<u8>,
}

impl WitnessWatch {
    /// Open `path`, named by the shim for conversation `id`, positioned at
    /// `mark`. `None` when the witness does not accept the name, the file is
    /// not a regular file of the daemon's user, or it is shorter than `mark`.
    pub(crate) fn open(
        witness: &StoreWitness,
        path: &Path,
        mark: impl Into<Mark>,
        id: &str,
    ) -> Option<WitnessWatch> {
        let mark = mark.into();
        if !path.is_absolute() || !witness.file_names(path, id) {
            return None;
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let mut file = options.open(path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() < mark.len {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            // SAFETY: `getuid` has no preconditions and cannot fail.
            if meta.uid() != unsafe { libc::getuid() } {
                return None;
            }
            // #2629 (PR #2632 review): a log another account can write could
            // carry a line that confirms a restore the agent never made. An
            // agent's own store (Codex's rollout file) is left to its own
            // mode: whoever can write it can rewrite the conversation itself.
            let log = matches!(
                witness.source(),
                crate::agent_registry::WitnessSource::LogOption { .. }
            );
            // And only the file the shim prepared: in a folder another
            // account can rename files in, an older log could be put back
            // under its name.
            if log && (meta.mode() & 0o022 != 0 || mark.file != Some((meta.dev(), meta.ino()))) {
                return None;
            }
        }
        #[cfg(windows)]
        {
            use crate::platform::{fsperm, trusted_dir};
            use std::os::windows::io::AsRawHandle as _;
            let log = matches!(
                witness.source(),
                crate::agent_registry::WitnessSource::LogOption { .. }
            );
            fsperm::verify_owner_is_user_or_administrators(file.as_raw_handle()).ok()?;
            // As above, for a log.
            if log
                && (!fsperm::only_this_user_writes(&file)
                    || mark.file != trusted_dir::identity_of(&file).ok())
            {
                return None;
            }
        }
        file.seek(SeekFrom::Start(mark.len)).ok()?;
        Some(WitnessWatch {
            file,
            read: 0,
            line: Vec::new(),
            skipping: false,
            chunk: Vec::new(),
        })
    }

    /// Read what was appended since the last poll, at most
    /// [`MAX_READ_PER_POLL`], and answer what the first complete line among
    /// it that says anything about conversation `id` says. A line still
    /// being written is kept for the next poll.
    pub(crate) fn poll(&mut self, witness: &StoreWitness, id: &str) -> Witnessed {
        let budget = MAX_READ_TOTAL.saturating_sub(self.read);
        let want = MAX_READ_PER_POLL.min(usize::try_from(budget).unwrap_or(usize::MAX));
        if want == 0 {
            return Witnessed::Nothing;
        }
        if self.chunk.len() < want {
            self.chunk.resize(want, 0);
        }
        let Ok(got) = self.file.read(&mut self.chunk[..want]) else {
            return Witnessed::Nothing;
        };
        self.read += got as u64;
        for &byte in &self.chunk[..got] {
            if byte == b'\n' {
                let said = match std::str::from_utf8(&self.line) {
                    _ if self.skipping => Witnessed::Nothing,
                    Ok(line) if witness.names(line, id) => Witnessed::Opened,
                    Ok(line) if witness.refutes(line, id) => Witnessed::Lacks,
                    _ => Witnessed::Nothing,
                };
                self.line.clear();
                self.skipping = false;
                if said != Witnessed::Nothing {
                    return said;
                }
            } else if !self.skipping {
                if self.line.len() >= MAX_LINE {
                    self.line.clear();
                    self.skipping = true;
                } else {
                    self.line.push(byte);
                }
            }
        }
        Witnessed::Nothing
    }
}

/// Issue #2879: the file an agent writes when it opens a conversation for
/// writing ([`StoreWitness::writer_lock`]), watched for a write after the
/// restored agent started: Codex 0.169.0 and later reopen a conversation
/// without writing a line to its rollout file before a prompt, but create
/// or rewrite its writer lock. A blank Codex locks the new conversation it
/// opens, under that one's id, never this one.
#[derive(Debug, Clone)]
pub(crate) struct WriterLock {
    path: std::path::PathBuf,
    /// When the restored agent was spawned, compared at full precision:
    /// a write before it, even in the same second, carries an earlier
    /// modification time, since the clock a filesystem stamps files from
    /// trails the system clock rather than leading it. So a lock left by an
    /// earlier start never confirms this one. The cost is on a filesystem
    /// that keeps whole seconds: a write in the second of the spawn is
    /// missed there, and Codex takes its lock seconds after it starts.
    since: std::time::SystemTime,
}

impl WriterLock {
    /// The writer lock `witness` names for conversation `id` from `file`,
    /// the witness file the shim named, to be written at `since` or later.
    pub(crate) fn of(
        witness: &StoreWitness,
        file: &Path,
        id: &str,
        since: std::time::SystemTime,
    ) -> Option<WriterLock> {
        let path = witness.writer_lock(file, id)?;
        path.is_absolute().then_some(WriterLock { path, since })
    }

    /// Whether the lock was written at or after the agent started: a
    /// regular file, not reached through a link at its last component,
    /// owned by the daemon's user, modified at or after the moment the agent
    /// was spawned.
    pub(crate) fn taken(&self) -> bool {
        let Ok(meta) = std::fs::symlink_metadata(&self.path) else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            // SAFETY: `getuid` has no preconditions and cannot fail.
            if meta.uid() != unsafe { libc::getuid() } {
                return false;
            }
        }
        meta.is_file() && meta.modified().is_ok_and(|at| at >= self.since)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_registry::CODEX_ROLLOUT_WITNESS;
    use std::io::Write as _;

    const ID: &str = "01a22c97-0fe7-70e1-b272-e6a3747b84e1";

    fn rollout(dir: &Path) -> std::path::PathBuf {
        dir.join(format!("rollout-2026-11-30T13-13-47-{ID}.jsonl"))
    }

    fn named(id: &str) -> String {
        format!(
            "{}\n",
            serde_json::json!({"type": "event_msg", "payload": {"type": "thread_settings_applied", "thread_id": id}})
        )
    }

    /// Issue #2879: Codex's writer lock confirms only when it was written in
    /// the moment the agent was spawned or later (not earlier in that
    /// second), as a regular file of this user, never through a link.
    #[cfg(unix)]
    #[test]
    fn a_writer_lock_confirms_only_when_written_since_the_start() {
        use std::time::{Duration, SystemTime};
        let home = tempfile::tempdir().unwrap();
        let day = home.path().join("sessions/2026/11/30");
        std::fs::create_dir_all(&day).unwrap();
        let locks = home.path().join("thread-writer-locks");
        std::fs::create_dir_all(&locks).unwrap();
        let lock_path = locks.join(format!("{ID}.lock"));
        let file = rollout(&day);
        // A spawn a little in the past, so the write below is after it
        // whatever the filesystem's clock granularity.
        let now = SystemTime::now() - Duration::from_secs(5);
        let lock = WriterLock::of(&CODEX_ROLLOUT_WITNESS, &file, ID, now).expect("a lock");
        assert!(!lock.taken(), "no lock file yet");
        std::fs::write(&lock_path, "").unwrap();
        assert!(lock.taken(), "a lock written since the start confirms");
        let old = std::fs::File::options()
            .write(true)
            .open(&lock_path)
            .unwrap();
        old.set_modified(now - Duration::from_secs(3600)).unwrap();
        assert!(!lock.taken(), "a lock left from before the start does not");
        old.set_modified(now - Duration::from_millis(1)).unwrap();
        assert!(
            !lock.taken(),
            "nor one written just before the start, in its own second"
        );
        old.set_modified(now).unwrap();
        assert!(lock.taken(), "one written at the start does");
        std::fs::remove_file(&lock_path).unwrap();
        let elsewhere = home.path().join("elsewhere.lock");
        std::fs::write(&elsewhere, "").unwrap();
        std::os::unix::fs::symlink(&elsewhere, &lock_path).unwrap();
        assert!(!lock.taken(), "a link is not the lock");
        std::fs::remove_file(&lock_path).unwrap();
        std::fs::create_dir(&lock_path).unwrap();
        assert!(!lock.taken(), "a folder is not the lock");
        assert!(
            WriterLock::of(&crate::agent_registry::AGY_LOG_WITNESS, &file, ID, now).is_none(),
            "an agent that keeps no lock has none"
        );
    }

    /// #2492: only a complete line appended past the shim's mark confirms;
    /// one before the mark, a partial line, or a line naming another thread
    /// does not.
    #[test]
    fn a_watch_reads_only_complete_lines_past_the_mark() {
        let dir = tempfile::tempdir().unwrap();
        let path = rollout(dir.path());
        let before = named(ID);
        std::fs::write(&path, &before).unwrap();
        let w = &CODEX_ROLLOUT_WITNESS;
        let mut watch = WitnessWatch::open(w, &path, before.len() as u64, ID).unwrap();
        assert_eq!(
            watch.poll(w, ID),
            Witnessed::Nothing,
            "the line before the mark is not read"
        );
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(named("01a22c97-0fe7-70e1-b272-e6a3747b84e2").as_bytes())
            .unwrap();
        assert_eq!(watch.poll(w, ID), Witnessed::Nothing, "another thread");
        let line = named(ID);
        let (head, tail) = line.split_at(20);
        file.write_all(head.as_bytes()).unwrap();
        assert_eq!(
            watch.poll(w, ID),
            Witnessed::Nothing,
            "a line still being written"
        );
        file.write_all(tail.as_bytes()).unwrap();
        assert_eq!(watch.poll(w, ID), Witnessed::Opened, "the completed line");
    }

    /// #2492: the file is not read when its name is not the conversation's,
    /// it is a link, or it is shorter than the mark.
    #[test]
    fn a_watch_refuses_another_name_a_link_or_a_truncated_file() {
        let dir = tempfile::tempdir().unwrap();
        let w = &CODEX_ROLLOUT_WITNESS;
        let path = rollout(dir.path());
        std::fs::write(&path, "{}\n").unwrap();
        assert!(WitnessWatch::open(w, &path, 3, ID).is_some());
        assert!(WitnessWatch::open(w, &path, 4, ID).is_none(), "truncated");
        let other = dir
            .path()
            .join("rollout-x-01a22c97-0fe7-70e1-b272-e6a3747b84e2.jsonl");
        std::fs::write(&other, "").unwrap();
        assert!(
            WitnessWatch::open(w, &other, 0, ID).is_none(),
            "another name"
        );
        assert!(
            WitnessWatch::open(w, Path::new("rollout-x-a.jsonl"), 0, ID).is_none(),
            "relative"
        );
        #[cfg(unix)]
        {
            let sub = dir.path().join("sub");
            std::fs::create_dir(&sub).unwrap();
            let link = rollout(&sub);
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(WitnessWatch::open(w, &link, 0, ID).is_none(), "a link");
        }
    }

    /// #2492: a line longer than the bound is skipped whole, and the line
    /// after it is still read.
    #[test]
    fn an_overlong_line_is_skipped_and_the_next_one_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = rollout(dir.path());
        let mut body = vec![b'x'; MAX_LINE + 10];
        body.push(b'\n');
        body.extend_from_slice(named(ID).as_bytes());
        std::fs::write(&path, &body).unwrap();
        let w = &CODEX_ROLLOUT_WITNESS;
        let mut watch = WitnessWatch::open(w, &path, 0, ID).unwrap();
        let mut confirmed = false;
        for _ in 0..10 {
            if watch.poll(w, ID) == Witnessed::Opened {
                confirmed = true;
                break;
            }
        }
        assert!(confirmed);
    }

    /// The mark the shim records for the empty log it prepared at `path`.
    #[cfg(unix)]
    fn prepared(path: &Path) -> Mark {
        use std::os::unix::fs::MetadataExt as _;
        let meta = std::fs::metadata(path).unwrap();
        Mark {
            len: 0,
            file: Some((meta.dev(), meta.ino())),
        }
    }

    /// #2629 (PR #2632 review): an older owner-only `agy` log renamed into
    /// the place of the one the shim prepared is not read, and neither is a
    /// log whose acknowledgement names no file; the prepared one is.
    #[cfg(unix)]
    #[test]
    fn a_log_swapped_for_the_prepared_one_is_not_read() {
        use crate::agent_registry::AGY_LOG_WITNESS;
        use std::os::unix::fs::PermissionsExt as _;
        const AGY: &str = "d4fd8b51-357c-480a-8b07-74da149915f6";
        let w = &AGY_LOG_WITNESS;
        let dir = tempfile::tempdir().unwrap();
        let (log, older) = (dir.path().join("agy.log"), dir.path().join("older.log"));
        std::fs::write(&log, "").unwrap();
        std::fs::write(
            &older,
            format!("I1201 18:00:21.690488       1 common.go:496] Resuming conversation {AGY}\n"),
        )
        .unwrap();
        for file in [&log, &older] {
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let mark = prepared(&log);
        assert!(WitnessWatch::open(w, &log, mark, AGY).is_some());
        assert!(
            WitnessWatch::open(w, &log, 0, AGY).is_none(),
            "no file named"
        );
        std::fs::rename(&log, dir.path().join("away.log")).unwrap();
        std::fs::rename(&older, &log).unwrap();
        assert!(WitnessWatch::open(w, &log, mark, AGY).is_none(), "swapped");
    }

    /// #2629 (PR #2632 review): an `agy` log another account can write is
    /// not read; Codex's rollout file is held to its owner only.
    #[cfg(unix)]
    #[test]
    fn a_log_others_can_write_is_not_read() {
        use crate::agent_registry::AGY_LOG_WITNESS;
        use std::os::unix::fs::PermissionsExt as _;
        const AGY: &str = "d4fd8b51-357c-480a-8b07-74da149915f6";
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("agy.log");
        std::fs::write(&log, "").unwrap();
        for (mode, read) in [(0o600, true), (0o620, false), (0o602, false)] {
            std::fs::set_permissions(&log, std::fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(
                WitnessWatch::open(&AGY_LOG_WITNESS, &log, prepared(&log), AGY).is_some(),
                read,
                "{mode:o}"
            );
        }
        let path = rollout(dir.path());
        std::fs::write(&path, "").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o664)).unwrap();
        assert!(WitnessWatch::open(&CODEX_ROLLOUT_WITNESS, &path, 0, ID).is_some());
    }

    /// #2629: an `agy` debug log is read from the start of the file the
    /// shim named, and its unknown-conversation line answers straight away
    /// that the agent does not have it, while its earlier "not found
    /// locally" line does not.
    #[cfg(unix)]
    #[test]
    fn an_agy_log_answers_opened_or_lacks() {
        use crate::agent_registry::AGY_LOG_WITNESS;
        use std::os::unix::fs::PermissionsExt as _;
        const AGY: &str = "d4fd8b51-357c-480a-8b07-74da149915f6";
        let dir = tempfile::tempdir().unwrap();
        let w = &AGY_LOG_WITNESS;
        for (lines, said) in [
            (
                vec![
                    "I1201 18:00:21.000001       1 resolver.go:85] Model resolved".to_string(),
                    format!(
                        "I1201 18:00:21.690488       1 common.go:496] Resuming conversation {AGY}"
                    ),
                ],
                Witnessed::Opened,
            ),
            (
                vec![
                    format!(
                        "I1201 18:00:30.854406       1 server.go:3640] GetConversationDetail: conversation {AGY} not found locally, searching fallback import dirs"
                    ),
                    format!(
                        "W1201 18:00:30.854530       1 projectresolve.go:78] Conversation {AGY} not found, ignoring --conversation flag"
                    ),
                ],
                Witnessed::Lacks,
            ),
        ] {
            let path = dir.path().join("agy.log");
            std::fs::write(&path, lines.join("\n") + "\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            let mut watch = WitnessWatch::open(w, &path, prepared(&path), AGY).unwrap();
            assert_eq!(watch.poll(w, AGY), said, "{lines:?}");
        }
    }
}
