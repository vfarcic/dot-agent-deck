//! #2492: read a restore's store witness ([`crate::agent_registry::StoreWitness`]).
//!
//! A restored agent that reports nothing before its first prompt (Codex) is
//! confirmed by the line it writes, when it reopens the conversation, into
//! the file it keeps that conversation in. The launch shim names that file
//! and its length before it starts the agent
//! ([`crate::telemetry::shim::ack_witness`]); a [`WitnessWatch`] reads only
//! what is appended past that length, a bounded amount per poll, and answers
//! once a complete line says the agent opened the requested conversation.
//!
//! The file is opened once, by a path whose name the agent's witness accepts
//! for that conversation, without following a link at its last component,
//! and only when it is a regular file owned by the daemon's user. A file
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
        mark: u64,
        id: &str,
    ) -> Option<WitnessWatch> {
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
        let mut file = options.open(path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() < mark {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            // SAFETY: `getuid` has no preconditions and cannot fail.
            if meta.uid() != unsafe { libc::getuid() } {
                return None;
            }
        }
        file.seek(SeekFrom::Start(mark)).ok()?;
        Some(WitnessWatch {
            file,
            read: 0,
            line: Vec::new(),
            skipping: false,
            chunk: Vec::new(),
        })
    }

    /// Read what was appended since the last poll, at most
    /// [`MAX_READ_PER_POLL`], and answer whether a complete line among it
    /// says the agent opened conversation `id`. A line still being written
    /// is kept for the next poll.
    pub(crate) fn poll(&mut self, witness: &StoreWitness, id: &str) -> bool {
        let budget = MAX_READ_TOTAL.saturating_sub(self.read);
        let want = MAX_READ_PER_POLL.min(usize::try_from(budget).unwrap_or(usize::MAX));
        if want == 0 {
            return false;
        }
        if self.chunk.len() < want {
            self.chunk.resize(want, 0);
        }
        let Ok(got) = self.file.read(&mut self.chunk[..want]) else {
            return false;
        };
        self.read += got as u64;
        for &byte in &self.chunk[..got] {
            if byte == b'\n' {
                let named = !self.skipping
                    && std::str::from_utf8(&self.line).is_ok_and(|line| witness.names(line, id));
                self.line.clear();
                self.skipping = false;
                if named {
                    return true;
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
        false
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
        assert!(!watch.poll(w, ID), "the line before the mark is not read");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(named("01a22c97-0fe7-70e1-b272-e6a3747b84e2").as_bytes())
            .unwrap();
        assert!(!watch.poll(w, ID), "another thread");
        let line = named(ID);
        let (head, tail) = line.split_at(20);
        file.write_all(head.as_bytes()).unwrap();
        assert!(!watch.poll(w, ID), "a line still being written");
        file.write_all(tail.as_bytes()).unwrap();
        assert!(watch.poll(w, ID), "the completed line");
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
            if watch.poll(w, ID) {
                confirmed = true;
                break;
            }
        }
        assert!(confirmed);
    }
}
