//! PRD #1790 stage 1: how each agent the daemon started was launched, kept
//! across a daemon restart so a later stage can start it again.
//!
//! The work journal ([`crate::work_journal`]) holds refs, ids and paths only,
//! and its redaction refuses a path-like string outside `workspace` and keeps
//! free-text names out, so the launch command and the display name a restore
//! needs cannot go there. They are kept here instead: one JSON file per
//! attempt in `<state_dir>/launch-records/`, an owner-only directory (`0700`)
//! of owner-only files (`0600`), keyed by the attempt's journal ids so a
//! reader joins the two on `work` and `attempt`.
//!
//! **Written at spawn, by the daemon's own spawn path**, never from a client:
//! [`crate::work_tracking::WorkTracker::launch_recorded`], after the
//! generation is published and with no registry lock held. Each record is
//! written whole to a temporary name, `.pending-<16 hex>-<record name>`,
//! synced, and renamed into place, so a crash leaves the previous state or
//! the complete record, never half of one; a reader skips the temporary
//! names. A temporary file a crash left behind is removed by [`prune`] once
//! the run that wrote it (the run its record name carries) is no longer live,
//! so a temporary file of the live daemon's own run is never touched.
//!
//! **Retention follows the journal's.** A record is removed only by
//! [`prune`], which the daemon runs after each journal compaction round, and
//! only when a journal read the caller judged complete no longer holds the
//! record's work **and** the record is older than [`PRUNE_GRACE`]. The
//! daemon's judgement is `work_tracking::launch_read_incomplete`: a read
//! that was truncated, or that skipped a line of a newer schema or of a kind
//! this build does not know (either may name a work this build cannot see),
//! removes no record. A line the reader skipped as unparsable, too long or
//! torn does not stop a prune. So a record is not removed while the
//! journal read it is compared against holds its work; the grace covers a record written while its work's `opened` was still queued for the
//! journal's writer, or written after the read the prune compares against. A
//! work the journal never recorded (its event dropped from a full queue, or a
//! journal that could not open) has its record removed once the grace has
//! passed, since no restore can find that work either.
//!
//! **One listing looks at most [`MAX_LISTED`] directory entries.** A reader
//! whose listing stopped there says so ([`LaunchRead::truncated`]), and
//! [`read_all`] then answers an error rather than a partial set, so its
//! caller is not handed part of the store as if it were the whole.
//! [`prune`] lists the store in windows of that size, the next call
//! starting where the last stopped ([`PruneWindow`]), so successive calls
//! move through the store instead of repeating its first window.
//!
//! **What the reader checks, and what a consumer still must.** [`read_all`]
//! returns a record only when its `v` is [`SCHEMA_VERSION`] and its file
//! name is the one its own `attempt` names ([`file_name`]); anything else is
//! skipped and counted ([`read_all_with_stats`]). That makes a record
//! well-formed, not trustworthy as an instruction. A consumer that will act
//! on one (start a command from it, resume a session) must also: join the
//! record's `work` and `attempt` against a complete journal read, and refuse
//! a record whose attempt the journal does not hold under that work; refuse
//! an attempt with more than one candidate (two records for one attempt, or
//! an attempt the journal holds under two works) rather than pick one; check the session id against the agent's
//! own id syntax before using it; pass a resume id to the agent as one literal
//! argument, never interpolated into shell text; open the `cwd` and a saved
//! dispatch task without following symlinks and check they are owned by the
//! user and not writable by others; and keep the check that the old agent
//! process is gone before starting anything. Who may act is a person through
//! the wire, or the daemon's own automatic restore through entries the wire
//! cannot reach (PRD #1790; the rules are in the maintainer page below).
//!
//! The maintainer page is `docs/develop/work-journal.md`.

use std::collections::HashSet;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::event::AgentType;
use crate::platform::trusted_dir::{TrustedDir, valid_component};
use crate::work_journal::{AttemptId, WorkId};

/// The directory under the state directory.
pub const DIR_NAME: &str = "launch-records";

/// The record schema this build writes.
pub const SCHEMA_VERSION: u64 = 1;

/// A record whose work the journal no longer holds is removed only once it is
/// at least this old. See the module docs.
pub const PRUNE_GRACE: Duration = Duration::from_secs(60 * 60);

/// The largest record a reader opens; a larger file is skipped.
const MAX_RECORD_BYTES: u64 = 256 * 1024;

/// The prefix of a record being written, which a reader skips.
const TEMP_PREFIX: &str = ".pending-";

/// The hex digits of a temporary name's nonce.
const NONCE_HEX: usize = 16;

/// The most crash-left temporary files one [`prune`] removes.
const MAX_PENDING_REMOVED: usize = 256;

/// The most directory entries one listing looks at.
pub const MAX_LISTED: usize = 65_536;

const EXTENSION: &str = ".json";

/// PRD #1790 round 7: the spawn environment entry carrying a restore's
/// launch nonce ([`LaunchRecord::launch_nonce`]). The daemon takes it out of
/// the environment before the child is started, so the agent does not see it
/// and a respawn, which replays the environment, does not carry it.
pub const ENV_LAUNCH_NONCE: &str = "DOT_AGENT_DECK_LAUNCH_NONCE";

/// Issue #3029: the spawn environment entry naming the attempt a restore or
/// start over makes this start for ([`LaunchRecord::restore_of`]), taken out
/// of the environment as [`ENV_LAUNCH_NONCE`] is.
pub const ENV_RESTORE_OF: &str = "DOT_AGENT_DECK_LAUNCH_RESTORE_OF";

/// How one attempt was launched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchRecord {
    /// [`SCHEMA_VERSION`].
    pub v: u64,
    /// The work the attempt served, as the journal names it.
    pub work: WorkId,
    /// The attempt (`<run>/<agent id>`), as the journal names it.
    pub attempt: AttemptId,
    /// The command exactly as the spawn's caller gave it, before the daemon
    /// wrapped it; `None` when the spawn ran the default shell.
    pub command: Option<String>,
    /// The `SHELL` wrapper-choice override the spawn carried, if any; `None`
    /// means it ran under the daemon's own default shell.
    pub shell: Option<String>,
    /// The agent the command runs, when the spawn said.
    pub agent_type: Option<AgentType>,
    /// The folder it started in, as an absolute path. `None` when it could
    /// not be resolved, and when it could not be confirmed: a start whose
    /// folder had been moved away, replaced or removed
    /// ([`Self::cwd_moved_from`]), and a pathname start that fell back to
    /// `HOME` while the folder it asked for named no directory, when that
    /// folder names one again after the spawn
    /// ([`crate::agent_pty::AgentPty::launch_dir`]).
    pub cwd: Option<String>,
    /// The absolute path a start's folder was moved, replaced or removed
    /// from: for a prepared start, the path it asked for, when the directory
    /// it was verified against and entered was no longer at that path at
    /// launch and no other path naming that directory could be found; for a
    /// pathname start, the folder it resolved, when that path no longer named
    /// the same directory once the child existed. `cwd` is then `None`: this
    /// path names a different directory, or nothing, and a restore must not
    /// start the agent there. Absent from the file otherwise (a record
    /// written before it existed reads `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd_moved_from: Option<String>,
    /// PR #2660 fix20: the identity of the directory [`Self::cwd`] named, a
    /// final symlink followed as `chdir` follows it, sampled when the folder
    /// was resolved, before the spawn, and checked again after it: a sampled
    /// check, not a proof of where the agent started. `cwd` keeps the
    /// spelling the start used, a symlink included, so a restore checks that
    /// the path still leads to this directory, rather than to one a
    /// retargeted symlink leads to now.
    /// Absent when `cwd` is, off Unix, and from every record written before
    /// it existed (still schema v1: an older reader ignores it, and a
    /// record without it is restored by its path alone).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd_identity: Option<FolderIdentity>,
    /// The pane's display name.
    pub name: Option<String>,
    /// Its role, for a role pane of an orchestration.
    pub role: Option<String>,
    /// The orchestration's name, for a role pane.
    pub orchestration: Option<String>,
    /// The orchestration instance, for a role pane.
    pub orchestration_id: Option<String>,
    /// When it was written, in milliseconds since the Unix epoch.
    pub ts_ms: u64,
    /// PRD #1790 stage 3: the process id of the agent's child, as the
    /// daemon spawned it. Absent from the file when unknown, and from every
    /// record written before it existed (still schema v1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// When that process started, as [`crate::platform::proc::process_start_of`]
    /// reads it, so a later process given the same pid is not taken for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid_start: Option<u64>,
    /// PRD #2828: on Windows, the name of the job that holds the agent's whole
    /// tree and ends it with the daemon
    /// ([`crate::platform::proc::AgentProcessGroup::held_by`]), which is what
    /// [`process_gone`] asks there. Absent when the tree was not held that
    /// way, on Unix, and from every record written before it existed (still
    /// schema v1: an older reader ignores it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    /// PRD #2828: on Windows, the start of the computer the agent was launched
    /// in ([`crate::auto_restore::boot_id`]): none of its processes is left
    /// after another one. Absent on Unix, and from every record written before
    /// it existed (still schema v1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot: Option<String>,
    /// PRD #2828: on Windows, whether the deck that launched it ran as
    /// administrator, and the agent with it ([`deck_is_elevated`]). Absent as
    /// `boot` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elevated: Option<bool>,
    /// PRD #1790 round 7: the launch nonce a restore drew for this start and
    /// handed the spawn as [`ENV_LAUNCH_NONCE`], so the fence it placed
    /// before the spawn can find this record, rather than an older launch's
    /// in the same pane, once the agent exists. Absent for a start no restore made, and from every record
    /// written before it existed (still schema v1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_nonce: Option<String>,
    /// Issue #3029: the attempt a restore or start over made this start for,
    /// so an agent interrupted before it was confirmed is not listed beside
    /// the one it was started for. Absent for a start no restore made, and
    /// from every record written before it existed (still schema v1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_of: Option<AttemptId>,
    /// PRD #1790 PR C: the agent launch running in this attempt's pane was
    /// started outside the deck's launcher ([`crate::launch_mark::LaunchCheck`]),
    /// so a restart cannot bring it back with its conversation; the restart
    /// forecast reads it, so it agrees with the agent's card. Rewritten each
    /// time the daemon decides a launch or the launch ends. Absent from the
    /// file when false, and from every record written before it existed
    /// (still schema v1: an older reader ignores it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outside_launcher: bool,
    /// PRD #1790 Stage 4: for a role pane, the rest of its seat in its
    /// orchestration, beside [`Self::role`], [`Self::orchestration`] and
    /// [`Self::orchestration_id`], so a restart can bring the agent back in
    /// that role ([`Self::tab_membership`]). Absent for every other launch,
    /// and from every record written before it existed (still schema v1: an
    /// older reader ignores it, and a team without it is not brought back).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat: Option<RoleSeat>,
    /// PRD #1886 (design 2.3): the kind of pane the spawn path fixed, so a
    /// restore brings the pane back as the same kind. Absent from every record
    /// written before it existed (still schema v1: an older reader ignores
    /// it); such a record is classified once from its frozen spawn-time fields
    /// ([`crate::control_plane::PaneKind::migrate`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_kind: Option<crate::control_plane::PaneKind>,
    /// Issue #2781: the authoring kind the pane was started as (a
    /// dispatcher, a schedule agent, an add-deck agent), so a restore that
    /// brings its conversation back brings it back as the same kind. Absent
    /// for every other launch, and from every record written before it
    /// existed (still schema v1: an older reader ignores it, and such a
    /// record restores with no kind). A kind this build does not know reads
    /// `None` rather than failing the whole record.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::agent_pty::lenient_authoring_kind"
    )]
    pub authoring_kind: Option<crate::authoring_seeds::AuthoringKind>,
}

/// PR #2660 fix20: a directory's device and inode numbers, as
/// [`LaunchRecord::cwd_identity`] keeps them.
///
/// PR #2660 fix22: a filesystem can hand a deleted directory's inode number
/// to the next directory it creates, so a project made at a checkout's path
/// after the checkout was deleted can carry the same `(dev, ino)`. Where the
/// filesystem reports them, the directory's birth time ([`Self::born`]) and
/// its inode generation ([`Self::generation`]) are kept beside the numbers,
/// and two identities that both carry one of them are the same directory
/// only when it agrees ([`Self::same_directory`]). Both are additive and
/// optional: absent where the filesystem or platform does not report them,
/// and from every record written before they existed, which are then
/// compared by `(dev, ino)` alone (the residual a reused inode leaves there).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderIdentity {
    pub dev: u64,
    pub ino: u64,
    /// The directory's birth time, as seconds and nanoseconds since the Unix
    /// epoch (`statx`'s `stx_btime` on Linux, `st_birthtime` on macOS, the
    /// creation time on Windows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub born: Option<(i64, u32)>,
    /// The directory's inode generation (`FS_IOC_GETVERSION`, Linux only),
    /// which filesystems such as ext4 and btrfs set afresh for each inode
    /// they allocate, a reused number included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
}

impl FolderIdentity {
    /// The device and inode numbers alone, with nothing to tell a reused
    /// inode apart.
    pub fn of_inode(dev: u64, ino: u64) -> Self {
        Self {
            dev,
            ino,
            born: None,
            generation: None,
        }
    }

    /// Whether `self` and `other` name the same directory: the same device
    /// and inode numbers, and, of the birth time and the generation, at
    /// least one that both sides carry agrees. So it is another directory
    /// only when every one of them both sides carry differs: a directory
    /// deleted and made again at the path, whose inode number was reused,
    /// differs in both where the filesystem keeps both (ext4), while, where
    /// both sides carry both, one whose generation (`chattr -v`) or birth
    /// time was edited in place still agrees in the other (PR #2660 fix24,
    /// fix22 audit S2). Where both sides carry only one of them, that one
    /// decides, so an in-place edit of it is refused: macOS records a birth
    /// time and no generation (`generation_of`), so there an edited birth
    /// time is refused. Where they carry neither, a record from an older deck
    /// or a filesystem that reports neither, the numbers alone do.
    pub fn same_directory(&self, other: &Self) -> bool {
        /// `Some(agreed)` when both carry the field.
        fn compare<T: PartialEq>(a: Option<T>, b: Option<T>) -> Option<bool> {
            Some(a? == b?)
        }
        let compared = [
            compare(self.born, other.born),
            compare(self.generation, other.generation),
        ];
        self.dev == other.dev
            && self.ino == other.ino
            && (compared.iter().all(Option::is_none) || compared.contains(&Some(true)))
    }

    /// PR #2660 fix52: whether `self`, an identity a launch record kept, and
    /// `current`, the identity read now, name the same directory when a
    /// reboot may lie between them. The device number does not survive a
    /// reboot on btrfs subvolumes, device-mapper, overlay and the other
    /// filesystems given an anonymous device, so an unmoved folder can come
    /// back under another one:
    ///
    /// - the same device number: exactly [`Self::same_directory`];
    /// - another device number: the same inode number, and each of the birth
    ///   time and the generation that `self` carries is carried by `current`
    ///   with the same value. One that differs, or that `current` does not
    ///   report, makes it another directory: every btrfs subvolume root has
    ///   inode number 256, and these fields tell one subvolume's root from
    ///   another's, except a snapshot's from its source's.
    ///
    /// Residual: where `self` carries neither (a filesystem that reports
    /// neither, or a record from a deck that kept neither), the inode number
    /// alone decides across a device change, so another directory with that
    /// inode number on another device is taken for the recorded one. It
    /// extends the numbers-only residual [`Self::same_directory`] leaves such
    /// a record.
    ///
    /// Residual (PR #2660 fix53, the reviewer's reading of btrfs, not
    /// measured here): a btrfs snapshot's root inode item is copied from its
    /// source, birth time and generation included, and the snapshot is given
    /// a new anonymous device. So a project replaced by a snapshot of itself
    /// (a snapper or timeshift rollback, which can happen within one boot)
    /// is taken for the recorded directory.
    ///
    /// Not for the launch-time check (`agent_pty::same_dir`): it compares two
    /// readings within one boot, where another device number is another
    /// directory, and keeps [`Self::same_directory`].
    pub fn same_directory_across_boots(&self, current: &Self) -> bool {
        if self.dev == current.dev {
            return self.same_directory(current);
        }
        /// Whether `current` carries the value `recorded` kept, if it kept one.
        fn kept<T: PartialEq>(recorded: Option<T>, current: Option<T>) -> bool {
            recorded.is_none_or(|recorded| current == Some(recorded))
        }
        self.ino == current.ino
            && kept(self.born, current.born)
            && kept(self.generation, current.generation)
    }

    /// PR #2660 fix53: whether two identities that launch records kept, of
    /// which neither is the later reading, name the same directory when a
    /// reboot may lie between them. Symmetric in its arguments:
    ///
    /// - the same device number: exactly [`Self::same_directory`];
    /// - another device number: the same inode number, and either both kept
    ///   neither the birth time nor the generation (the residual
    ///   [`Self::same_directory_across_boots`] documents), or they share at
    ///   least one kept field and every field both kept agrees. One side
    ///   keeping a field the other lacks entirely is no evidence of one
    ///   directory: it usually means the path led to another kind of
    ///   filesystem. A birth time alone against a birth time and a
    ///   generation still matches when the birth time agrees, which is
    ///   [`Self::of_path`]'s reading of a folder it cannot list.
    ///
    /// The btrfs snapshot residual of [`Self::same_directory_across_boots`]
    /// applies here too.
    pub fn same_recorded_directory_across_boots(&self, other: &Self) -> bool {
        if self.dev == other.dev {
            return self.same_directory(other);
        }
        /// `Some(agreed)` when both carry the field.
        fn compare<T: PartialEq>(a: Option<T>, b: Option<T>) -> Option<bool> {
            Some(a? == b?)
        }
        let kept_nothing = |id: &Self| id.born.is_none() && id.generation.is_none();
        let compared = [
            compare(self.born, other.born),
            compare(self.generation, other.generation),
        ];
        self.ino == other.ino
            && ((kept_nothing(self) && kept_nothing(other))
                || (compared.contains(&Some(true)) && !compared.contains(&Some(false))))
    }

    /// The identity of the directory `file` holds open, `None` when it is no
    /// directory.
    pub fn of_open_dir(file: &std::fs::File) -> Option<Self> {
        let meta = file.metadata().ok()?;
        if !meta.is_dir() {
            return None;
        }
        #[cfg(unix)]
        {
            Some(Self {
                generation: generation_of(file),
                ..Self::of_metadata(&meta)
            })
        }
        #[cfg(windows)]
        {
            let (dev, ino) = crate::platform::held_dir::file_identity(file)?;
            Some(Self {
                born: born_at(&meta),
                ..Self::of_inode(dev, ino)
            })
        }
    }

    /// The identity of the directory `path` names, a link followed; `None`
    /// when it names no directory.
    #[cfg(windows)]
    pub fn of_path(path: &std::path::Path) -> Option<Self> {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
        };
        let file = std::fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .ok()?;
        Self::of_open_dir(&file)
    }

    /// The identity of the directory `path` names, a final symlink followed
    /// as `chdir` follows it; `None` when it names no directory. The
    /// directory is read through a descriptor where it can be opened, so its
    /// numbers, birth time and generation are one directory's; otherwise
    /// (a folder that can be entered but not listed) from the path, without
    /// a generation.
    #[cfg(unix)]
    pub fn of_path(path: &std::path::Path) -> Option<Self> {
        use std::os::unix::fs::OpenOptionsExt as _;
        match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => Self::of_open_dir(&file),
            Err(_) => {
                let meta = std::fs::metadata(path).ok()?;
                meta.is_dir().then(|| Self::of_metadata(&meta))
            }
        }
    }

    #[cfg(unix)]
    fn of_metadata(meta: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt as _;
        Self {
            born: born_at(meta),
            ..Self::of_inode(meta.dev(), meta.ino())
        }
    }
}

/// When the directory with `meta` was created, for [`FolderIdentity::born`].
fn born_at(meta: &std::fs::Metadata) -> Option<(i64, u32)> {
    let since = meta
        .created()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some((i64::try_from(since.as_secs()).ok()?, since.subsec_nanos()))
}

/// The inode generation of the file `file` holds open, where the filesystem
/// reports one.
#[cfg(target_os = "linux")]
fn generation_of(file: &std::fs::File) -> Option<u64> {
    use std::os::fd::AsRawFd as _;
    let mut generation: libc::c_long = 0;
    // SAFETY: `FS_IOC_GETVERSION` writes one `long` through the pointer,
    // which points at a live, writable `c_long`; the descriptor is open for
    // the call's duration.
    let rc = unsafe {
        libc::ioctl(
            file.as_raw_fd(),
            libc::FS_IOC_GETVERSION,
            &mut generation as *mut libc::c_long,
        )
    };
    // Only compared for equality, so the bits are kept as they are.
    (rc == 0).then_some(generation as u64)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn generation_of(_file: &std::fs::File) -> Option<u64> {
    None
}

/// PRD #1790 Stage 4: what a role pane's launch record keeps of its
/// [`crate::agent_pty::TabMembership::Orchestration`] beyond the role, the
/// orchestration's name and its instance. A struct of its own rather than the
/// membership enum, so a variant a newer build adds cannot make this build
/// skip the record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleSeat {
    pub role_index: usize,
    #[serde(default)]
    pub is_start_role: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestration_cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_title: Option<String>,
}

impl LaunchRecord {
    /// PRD #1790 Stage 4: the membership a restore spawns this role's agent
    /// with, the one it was launched with; `None` for an agent that is not a
    /// role, and for a role whose record predates [`Self::seat`] or names no
    /// instance.
    pub fn tab_membership(&self) -> Option<crate::agent_pty::TabMembership> {
        let seat = self.seat.as_ref()?;
        Some(crate::agent_pty::TabMembership::Orchestration {
            name: self.orchestration.clone()?,
            role_index: seat.role_index,
            role_name: self.role.clone()?,
            is_start_role: seat.is_start_role,
            orchestration_cwd: seat.orchestration_cwd.clone(),
            display_title: seat.display_title.clone(),
            orchestration_id: Some(self.orchestration_id.clone()?),
        })
    }

    /// Whether this launch served an orchestration's role.
    pub fn is_role(&self) -> bool {
        self.role.is_some() || self.orchestration.is_some()
    }

    /// The agent a restore of this launch would bring back, where
    /// `reported` is the agent its latest conversation report named: the
    /// one the spawn said, else the reported one, else the one its command
    /// names. One rule for the restart forecast, the interrupted-work
    /// verdict the startup plan reads and a restore itself (PRD #1790 PR C),
    /// so the forecast, the stop guard and the plan agree.
    ///
    /// A plain shell started without an agent
    /// ([`crate::auto_restore::plain_shell`]) has none, whatever then ran in
    /// it: a command typed at its prompt is not a launch the deck can replay,
    /// and the saved workspace brings back the shell itself.
    pub fn restore_agent_type(&self, reported: Option<&AgentType>) -> Option<AgentType> {
        if self.agent_type.is_none() && crate::auto_restore::plain_shell(self.command.as_deref()) {
            return None;
        }
        self.agent_type
            .clone()
            .or_else(|| reported.cloned())
            .or_else(|| AgentType::from_command(self.command.as_deref()))
    }
}

/// PRD #1790 stage 3: why [`process_gone`] cannot say the agent a record
/// launched is gone. Its `Display` is the reason's wire code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessNotGone {
    /// A process with the record's pid and start time is running.
    StillRunning,
    /// The record holds no process identity (written before stage 3), or
    /// this platform cannot read a process's start time.
    OldProcessUnknown,
}

impl ProcessNotGone {
    /// The reason's wire code.
    pub fn code(self) -> &'static str {
        match self {
            ProcessNotGone::StillRunning => "still-running",
            ProcessNotGone::OldProcessUnknown => "old-process-unknown",
        }
    }
}

impl std::fmt::Display for ProcessNotGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

/// PRD #1790 stage 3: whether the agent `record` launched is gone, so a
/// resumed copy would not write to one conversation beside it. `Ok` only on
/// evidence: the kernel says no process holds the pid, or the process holding
/// it started at another time (another process). A record without both
/// fields proves nothing and is refused as unknown, as is a lookup that could
/// not read the process (review R1 / audit B1:
/// [`crate::platform::proc::ProcessProbe::Unknown`]) and every record on a
/// platform that cannot read a start time.
///
/// It checks the agent's own process only: a child of it still running in
/// its session is the restore verb's to look for. On Windows it answers for the
/// whole tree, through the job the record names ([`LaunchRecord::job`]), and
/// can wait there for processes that are ending: blocking.
pub fn process_gone(record: &LaunchRecord) -> Result<(), ProcessNotGone> {
    process_gone_within(record, ENDING_FOR)
}

/// How long a restore waits on Windows for processes that were told to end,
/// before it calls them running. For an agent that does run, that is how long
/// the answer takes, so whoever only asks in passing does not wait
/// ([`process_gone_within`]).
pub(crate) const ENDING_FOR: Duration = Duration::from_secs(3);

/// [`process_gone`], waiting for at most `wait`.
pub(crate) fn process_gone_within(
    record: &LaunchRecord,
    wait: Duration,
) -> Result<(), ProcessNotGone> {
    process_gone_by(record, crate::platform::proc::probe_process, wait)
}

/// What a launch record's `boot` is now.
pub(crate) fn this_boot() -> Option<String> {
    cfg!(windows).then(crate::auto_restore::boot_id).flatten()
}

/// Whether the computer was started again since `boot`
/// ([`LaunchRecord::boot`]). `false` when that cannot be told.
pub(crate) fn started_again_since(boot: Option<&str>) -> bool {
    boot.zip(this_boot()).is_some_and(|(then, now)| then != now)
}

/// Whether this deck runs as administrator, `None` where the deck does not ask
/// (off Windows) or Windows does not say.
pub(crate) fn deck_is_elevated() -> Option<bool> {
    #[cfg(windows)]
    {
        crate::platform::fsperm::runs_elevated().ok()
    }
    #[cfg(not(windows))]
    None
}

/// Whether nothing is left of the agent whose job is `job` and whose first
/// process is `first`, its pid and start time. Blocks for up to `wait`.
#[cfg(windows)]
pub(crate) fn job_gone(
    job: &str,
    first: Option<(u32, u64)>,
    wait: Duration,
) -> Result<(), ProcessNotGone> {
    use crate::platform::proc::{JobState, job_state};
    match job_state(job, first, wait) {
        JobState::Gone => Ok(()),
        JobState::Running => Err(ProcessNotGone::StillRunning),
        JobState::Unknown => Err(ProcessNotGone::OldProcessUnknown),
    }
}

/// [`process_gone`] with the process probe injected, for a test.
pub fn process_gone_with(
    record: &LaunchRecord,
    probe: impl Fn(u32) -> crate::platform::proc::ProcessProbe,
) -> Result<(), ProcessNotGone> {
    process_gone_by(record, probe, ENDING_FOR)
}

fn process_gone_by(
    record: &LaunchRecord,
    probe: impl Fn(u32) -> crate::platform::proc::ProcessProbe,
    wait: Duration,
) -> Result<(), ProcessNotGone> {
    use crate::platform::proc::ProcessProbe;
    #[cfg(not(windows))]
    let _ = wait;
    // No process outlives a start of the computer, nor does a job, so a
    // changed boot proves the agent gone, with a job or without one. Asked
    // first, it does not depend on a process number or a job name that
    // another process or account may have taken since (review A and audit N2,
    // PRD #2828).
    if started_again_since(record.boot.as_deref()) {
        return Ok(());
    }
    let (Some(pid), Some(started)) = (record.pid, record.pid_start) else {
        return Err(ProcessNotGone::OldProcessUnknown);
    };
    #[cfg(windows)]
    if let Some(job) = &record.job {
        return job_gone(job, Some((pid, started)), wait);
    }
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        return Err(ProcessNotGone::OldProcessUnknown);
    }
    // A pid the OS cannot hold (`pid_t` is signed) names no process.
    if i32::try_from(pid).is_err() {
        return Ok(());
    }
    match probe(pid) {
        ProcessProbe::Started(now) if now == started => Err(ProcessNotGone::StillRunning),
        // Audit F4b: a zombie runs nothing, whichever process it was.
        ProcessProbe::Started(_) | ProcessProbe::Absent | ProcessProbe::Exited => Ok(()),
        ProcessProbe::Unknown => Err(ProcessNotGone::OldProcessUnknown),
    }
}

/// Milliseconds since the Unix epoch, now.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// What [`prune`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PruneReport {
    pub removed: usize,
    pub kept: usize,
    /// It removed no record because the journal read was not complete.
    pub skipped_truncated: bool,
    /// Crash-left temporary files of runs no longer live that it removed.
    pub pending_removed: usize,
    /// The store held more entries than this call's window looked at; the
    /// next call ([`PruneWindow`]) starts after them.
    pub listing_truncated: bool,
}

/// Where the next [`prune`] call's listing starts, in directory order, so
/// that a store larger than one listing ([`MAX_LISTED`]) is cleaned over
/// successive calls instead of the same first window each time. Back at the
/// start once a listing reaches the end. Entries removed meanwhile can shift
/// a few later ones before the window; they are reached on the next pass.
#[derive(Debug, Default)]
pub struct PruneWindow(AtomicUsize);

impl PruneWindow {
    /// A window at the start of the store.
    pub const fn new() -> Self {
        Self(AtomicUsize::new(0))
    }
}

/// What [`read_all_with_stats`] read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchRead {
    pub records: Vec<LaunchRecord>,
    /// Files skipped: unreadable, unparsable, too large, of another schema
    /// version, or whose name is not the one their `attempt` names.
    pub skipped: usize,
    /// The listing stopped at [`MAX_LISTED`] entries with more left, so
    /// `records` and `skipped` cover only the entries it reached: a record
    /// missing from `records` may still be in the store.
    pub truncated: bool,
}

/// The file name of `attempt`'s record: `<run>-<agent>.json`. `None` when the
/// run is not a plain component (an attempt id never carries one).
pub fn file_name(attempt: &AttemptId) -> Option<String> {
    let (run, agent) = attempt.as_str().rsplit_once('/')?;
    let stem = format!("{run}-{agent}");
    valid_component(&stem).then(|| format!("{stem}{EXTENSION}"))
}

fn is_record_name(name: &str) -> bool {
    !name.starts_with('.') && name.ends_with(EXTENSION)
}

/// The run of a temporary name [`write`] makes, `.pending-<16 lowercase
/// hex>-<run>-<agent>.json`; `None` for any other name.
fn pending_run(name: &str) -> Option<&str> {
    let rest = name.strip_prefix(TEMP_PREFIX)?;
    let (nonce, record) = rest.split_at_checked(NONCE_HEX)?;
    if !nonce
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    let stem = record.strip_prefix('-')?.strip_suffix(EXTENSION)?;
    let (run, agent) = stem.rsplit_once('-')?;
    let attempt = AttemptId::new(run, agent.parse().ok()?)?;
    (file_name(&attempt)?.as_str() == record.strip_prefix('-')?).then_some(run)
}

/// The store's directory under `state_dir`, created owner-only when missing.
fn open_dir(state_dir: &Path, create: bool) -> io::Result<TrustedDir> {
    let anchor = TrustedDir::anchor(state_dir)?;
    let fresh = create && anchor.entry(DIR_NAME).is_err();
    let dir = anchor.child(DIR_NAME, create)?;
    if fresh {
        anchor.sync()?;
    }
    Ok(dir)
}

/// Write `record` under `state_dir`, replacing an earlier record of the same
/// attempt: whole to a temporary name, synced, then renamed into place.
pub fn write(state_dir: &Path, record: &LaunchRecord) -> io::Result<()> {
    let name = file_name(&record.attempt).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "the attempt id names no file")
    })?;
    let bytes = serde_json::to_vec(record).map_err(io::Error::other)?;
    let dir = open_dir(state_dir, true)?;
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(io::Error::other)?;
    let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    // The record name carries the writer's run, which is what lets `prune`
    // tell a crash-left temporary file from a live writer's.
    let temp = format!("{TEMP_PREFIX}{hex}-{name}");
    let result = (|| {
        let mut file = dir.create_new_owner_only(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        dir.rename(&temp, &name)?;
        dir.sync()
    })();
    if result.is_err() {
        let _ = dir.remove_file(&temp);
    }
    result
}

/// The valid records under `state_dir`, in no particular order, when one
/// listing reached every entry of the store; an error (`Other`) when the
/// store holds more entries than one listing looks at ([`MAX_LISTED`]), since
/// the set would then be partial ([`read_all_with_stats`] answers the part
/// it read, flagged). A missing directory is no records; a file that cannot
/// be read or parsed, whose `v` is not [`SCHEMA_VERSION`], or whose name is
/// not its attempt's ([`file_name`]) is skipped with a `warn!`, so one bad
/// file does not hide the rest. See the module docs for what a consumer must
/// still check.
pub fn read_all(state_dir: &Path) -> io::Result<Vec<LaunchRecord>> {
    read_all_limited(state_dir, MAX_LISTED)
}

/// [`read_all`] with the listing's size passed in.
fn read_all_limited(state_dir: &Path, limit: usize) -> io::Result<Vec<LaunchRecord>> {
    let read = read_limited(state_dir, limit)?;
    if read.truncated {
        return Err(io::Error::other(format!(
            "the launch-record store holds more than {limit} entries; the listing is incomplete"
        )));
    }
    Ok(read.records)
}

/// The record of `attempt` under `state_dir`, `None` when there is none.
/// An error for a record that cannot be read or is not valid, as
/// [`read_all`] would skip it.
pub fn read_attempt(state_dir: &Path, attempt: &AttemptId) -> io::Result<Option<LaunchRecord>> {
    let name = file_name(attempt).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "the attempt id names no file")
    })?;
    let dir = match open_dir(state_dir, false) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    match read_one(&dir, &name) {
        Ok(record) => Ok(Some(record)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// [`read_all`], counting what it skipped, and answering the part it read
/// when the listing was cut short ([`LaunchRead::truncated`]).
pub fn read_all_with_stats(state_dir: &Path) -> io::Result<LaunchRead> {
    read_limited(state_dir, MAX_LISTED)
}

/// [`read_all_with_stats`], as the daemon judges which agents come back: a
/// record that does not say how the agent's processes were held names no
/// process on Windows, where its pid alone proves nothing
/// ([`LaunchRecord::job`]). So each check that asks for the old process finds
/// it unknown, before anybody is offered a restore that would be refused.
pub fn read_to_restore(state_dir: &Path) -> io::Result<LaunchRead> {
    let mut read = read_all_with_stats(state_dir)?;
    if cfg!(windows) {
        for record in read.records.iter_mut().filter(|r| r.job.is_none()) {
            record.pid = None;
            record.pid_start = None;
        }
    }
    Ok(read)
}

/// [`read_all_with_stats`] with the listing's size passed in.
fn read_limited(state_dir: &Path, limit: usize) -> io::Result<LaunchRead> {
    let dir = match open_dir(state_dir, false) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(LaunchRead::default()),
        Err(e) => return Err(e),
    };
    let listing = list_names(&dir, 0, limit)?;
    let (named, skipped) = read_named(&dir, &listing.names);
    Ok(LaunchRead {
        records: named.into_iter().map(|(_, record)| record).collect(),
        skipped,
        truncated: listing.truncated,
    })
}

/// One listing of the store's directory.
struct Listing {
    /// The UTF-8 names among the entries it looked at.
    names: Vec<String>,
    /// More entries followed the last one it looked at.
    truncated: bool,
}

/// The entries of `dir` in directory order past the first `skip`, at most
/// `limit` of them. A name that is not UTF-8 takes its place in the count
/// and is not answered.
fn list_names(dir: &TrustedDir, skip: usize, limit: usize) -> io::Result<Listing> {
    let mut stream = dir.stream()?;
    let mut names = Vec::new();
    let (mut position, mut looked) = (0usize, 0usize);
    while let Some(name) = stream.next_name() {
        let name = name?;
        position += 1;
        if position <= skip {
            continue;
        }
        if looked >= limit {
            return Ok(Listing {
                names,
                truncated: true,
            });
        }
        looked += 1;
        if let Some(name) = name.to_str() {
            names.push(name.to_string());
        }
    }
    Ok(Listing {
        names,
        truncated: false,
    })
}

/// The valid records among `names`, with their names, and how many record
/// names it skipped.
fn read_named(dir: &TrustedDir, names: &[String]) -> (Vec<(String, LaunchRecord)>, usize) {
    let mut records = Vec::new();
    let mut skipped = 0;
    for name in names {
        if !is_record_name(name) {
            continue;
        }
        match read_one(dir, name) {
            Ok(record) => records.push((name.clone(), record)),
            Err(error) => {
                skipped += 1;
                warn!(%name, %error, "launch records: skipped a record");
            }
        }
    }
    (records, skipped)
}

fn read_one(dir: &TrustedDir, name: &str) -> io::Result<LaunchRecord> {
    let file = dir.open_regular(name)?;
    let mut bytes = Vec::new();
    file.take(MAX_RECORD_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the record is too large",
        ));
    }
    let record: LaunchRecord = serde_json::from_slice(&bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if record.v != SCHEMA_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("schema version {} is not {SCHEMA_VERSION}", record.v),
        ));
    }
    if file_name(&record.attempt).as_deref() != Some(name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the file name is not the one its attempt names",
        ));
    }
    Ok(record)
}

/// Among the entries of this call's listing window ([`PruneWindow`], at
/// most [`MAX_LISTED`] entries), remove the records whose work
/// `journal_works` (the works of a journal read) does not hold, once they are
/// at least [`PRUNE_GRACE`] older than `now_ms`. `incomplete` says the
/// caller judged that read incomplete, and then no record is removed. Either
/// way, the temporary files a crash left behind ([`write`]) in the window
/// are removed, at most [`MAX_PENDING_REMOVED`] a call, when `run_is_live`
/// says the run their name carries is not live. A record is removed only on
/// what was seen (the record, and its work's absence from the journal read),
/// never on an entry's absence from the listing, so a window that did not
/// reach the end of the store only means fewer entries were looked at this
/// call ([`PruneReport::listing_truncated`]). See the module docs.
pub fn prune(
    state_dir: &Path,
    journal_works: &HashSet<WorkId>,
    incomplete: bool,
    now_ms: u64,
    run_is_live: impl Fn(&str) -> bool,
    window: &PruneWindow,
) -> io::Result<PruneReport> {
    prune_limited(
        state_dir,
        journal_works,
        incomplete,
        now_ms,
        run_is_live,
        window,
        MAX_LISTED,
    )
}

/// [`prune`] with the window's size passed in.
fn prune_limited(
    state_dir: &Path,
    journal_works: &HashSet<WorkId>,
    incomplete: bool,
    now_ms: u64,
    run_is_live: impl Fn(&str) -> bool,
    window: &PruneWindow,
    limit: usize,
) -> io::Result<PruneReport> {
    let mut report = PruneReport::default();
    let dir = match open_dir(state_dir, false) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(report),
        Err(e) => return Err(e),
    };
    let mut start = window.0.load(Ordering::Relaxed);
    let mut listing = list_names(&dir, start, limit)?;
    if start > 0 && listing.names.is_empty() && !listing.truncated {
        // The store shrank below the window's start: begin again.
        start = 0;
        listing = list_names(&dir, 0, limit)?;
    }
    report.listing_truncated = listing.truncated;
    window.0.store(
        if listing.truncated { start + limit } else { 0 },
        Ordering::Relaxed,
    );
    for name in &listing.names {
        if report.pending_removed >= MAX_PENDING_REMOVED {
            break;
        }
        let Some(run) = pending_run(name) else {
            continue;
        };
        if run_is_live(run) {
            continue;
        }
        match dir.remove_file(name) {
            Ok(()) => report.pending_removed += 1,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(error) => warn!(%name, %error, "launch records: could not remove a temporary file"),
        }
    }
    if incomplete {
        report.skipped_truncated = true;
    } else {
        let (records, _) = read_named(&dir, &listing.names);
        let grace = u64::try_from(PRUNE_GRACE.as_millis()).unwrap_or(u64::MAX);
        let cutoff = now_ms.saturating_sub(grace);
        for (name, record) in records {
            if journal_works.contains(&record.work) || record.ts_ms > cutoff {
                report.kept += 1;
                continue;
            }
            match dir.remove_file(&name) {
                Ok(()) => report.removed += 1,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    report.kept += 1;
                    warn!(%name, %error, "launch records: could not remove a record");
                }
            }
        }
    }
    if report.removed > 0 || report.pending_removed > 0 {
        let _ = dir.sync();
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deck_identity::DeckId;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    use spec::spec;

    /// Scenario: Write and read an agent launch with its process identity, then read the same v1 record with those additive fields absent. Restore refuses a still-running process and an unknown old process, and allows a process that is gone.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[spec("journal/restore/006")]
    #[test]
    fn journal_restore_006_launch_process_identity_round_trips_and_prevents_two_writers() {
        let state = tempfile::tempdir().unwrap();
        let mut r = record(&work(), 7, 42);
        r.pid = Some(std::process::id());
        r.pid_start = Some(
            crate::platform::proc::process_start_of(std::process::id())
                .expect("the test process is live"),
        );
        write(state.path(), &r).unwrap();
        assert_eq!(read_all(state.path()).unwrap(), vec![r.clone()]);
        let encoded = serde_json::to_value(&r).unwrap();
        assert_eq!(encoded["v"], 1, "pid fields are additive in schema v1");
        assert_eq!(encoded["pid"], std::process::id());
        assert_eq!(encoded["pid_start"], r.pid_start.unwrap());
        assert_eq!(
            process_gone(&r).map_err(|reason| reason.to_string()),
            Err("still-running".into())
        );

        let mut v1 = encoded;
        v1.as_object_mut().unwrap().remove("pid");
        v1.as_object_mut().unwrap().remove("pid_start");
        let legacy: LaunchRecord = serde_json::from_value(v1).unwrap();
        assert_eq!(legacy.pid, None);
        assert_eq!(legacy.pid_start, None);
        assert_eq!(
            process_gone(&legacy).map_err(|reason| reason.to_string()),
            Err("old-process-unknown".into())
        );
        write(state.path(), &legacy).unwrap();
        assert_eq!(read_all(state.path()).unwrap(), vec![legacy.clone()]);
        let absent = serde_json::to_value(&legacy).unwrap();
        assert!(absent.get("pid").is_none());
        assert!(absent.get("pid_start").is_none());

        // A partial process identity is also too little evidence to resume.
        let mut partial = legacy;
        partial.pid = r.pid;
        assert_eq!(
            process_gone(&partial).map_err(|reason| reason.to_string()),
            Err("old-process-unknown".into())
        );
        partial.pid = None;
        partial.pid_start = r.pid_start;
        assert_eq!(
            process_gone(&partial).map_err(|reason| reason.to_string()),
            Err("old-process-unknown".into())
        );

        // u32::MAX cannot name an OS pid (pid_t is signed).
        r.pid = Some(u32::MAX);
        r.pid_start = Some(1);
        assert!(process_gone(&r).is_ok());
    }

    /// PRD #1790 stage 3 (review R1 / audit B1): only evidence makes the old
    /// process gone. A lookup that failed for a pid some process may still
    /// hold is unknown; the kernel's "no such process" and a different start
    /// time (a reused pid) are gone; the recorded start time is running.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_failed_process_lookup_is_never_taken_as_the_process_being_gone() {
        use crate::platform::proc::ProcessProbe;
        let mut r = record(&work(), 7, 42);
        r.pid = Some(4242);
        r.pid_start = Some(1000);
        let gone = |probe: ProcessProbe| {
            process_gone_with(&r, |pid| {
                assert_eq!(pid, 4242);
                probe
            })
            .map_err(|reason| reason.to_string())
        };
        assert_eq!(
            gone(ProcessProbe::Unknown),
            Err("old-process-unknown".into()),
            "a live process whose identity could not be read"
        );
        assert_eq!(gone(ProcessProbe::Absent), Ok(()));
        assert_eq!(gone(ProcessProbe::Exited), Ok(()), "a zombie runs nothing");
        assert_eq!(gone(ProcessProbe::Started(2000)), Ok(()), "a reused pid");
        assert_eq!(
            gone(ProcessProbe::Started(1000)),
            Err("still-running".into())
        );
    }

    fn work() -> WorkId {
        WorkId::mint(&DeckId::parse("abcdefgh").unwrap()).unwrap()
    }

    fn record(work: &WorkId, agent: u64, ts_ms: u64) -> LaunchRecord {
        LaunchRecord {
            pane_kind: None,
            authoring_kind: None,
            v: SCHEMA_VERSION,
            work: work.clone(),
            attempt: AttemptId::new("0123abcd", agent).unwrap(),
            command: Some("claude --model x 'quoted arg'".into()),
            shell: None,
            agent_type: Some(AgentType::ClaudeCode),
            cwd: Some("/abs/folder".into()),
            cwd_moved_from: None,
            cwd_identity: None,
            name: Some("A name with spaces".into()),
            role: Some("coder".into()),
            orchestration: Some("tdd".into()),
            orchestration_id: Some("orch-1".into()),
            ts_ms,
            pid: None,
            pid_start: None,
            job: None,
            boot: None,
            elevated: None,
            launch_nonce: None,
            restore_of: None,
            outside_launcher: false,
            seat: None,
        }
    }

    /// Security audit: an agent whose job could not be made, or would not end
    /// with the daemon, has a record without a job. It is never taken for gone,
    /// neither while its process runs nor after, and a restore finds no process
    /// in it to ask for.
    #[cfg(windows)]
    #[test]
    fn an_agent_without_a_job_is_never_taken_for_gone() {
        let state = crate::test_temp::tempdir().unwrap();
        let mut held_by_nothing = record(&work(), 1, 1);
        held_by_nothing.pid = Some(std::process::id());
        held_by_nothing.pid_start = crate::platform::proc::process_start_of(std::process::id());
        assert!(held_by_nothing.pid_start.is_some());
        let unknown = Err(ProcessNotGone::OldProcessUnknown);
        assert_eq!(process_gone(&held_by_nothing), unknown, "it runs");
        // No process started then.
        held_by_nothing.pid_start = Some(1);
        assert_eq!(process_gone(&held_by_nothing), unknown, "it is gone");

        write(state.path(), &held_by_nothing).unwrap();
        let read = read_to_restore(state.path()).unwrap().records;
        assert_eq!((read[0].pid, read[0].pid_start), (None, None));
        assert_eq!(process_gone(&read[0]), unknown);
    }

    /// After the computer was started again nothing of the agent is left, with or
    /// without a job. Only Windows' records say which start it was.
    #[cfg(windows)]
    #[test]
    fn an_agent_from_before_the_computer_restarted_is_gone() {
        let mut earlier = record(&work(), 1, 1);
        earlier.boot = this_boot();
        assert!(earlier.boot.is_some());
        let unknown = Err(ProcessNotGone::OldProcessUnknown);
        assert_eq!(process_gone(&earlier), unknown);
        earlier.boot = Some("an earlier start".into());
        assert_eq!(process_gone(&earlier), Ok(()));

        // Review A: the agent's first process's number now belongs to a
        // process of the system's, which an ordinary deck may not open as it
        // opens its own, and its job's name is free. The boot alone answers.
        earlier.job = Some(format!(r"Global\dot-agent-deck-agent-{}", "0".repeat(32)));
        (earlier.pid, earlier.pid_start) = (Some(4), Some(1));
        assert_eq!(process_gone(&earlier), Ok(()));
    }

    /// PR #2660 fix20: the folder's identity is an additive field. It is
    /// written when known, read back, absent from a record without it, and
    /// a record written before it existed still reads, as `None`.
    #[test]
    fn a_folder_identity_is_an_additive_field() {
        let w = work();
        let mut with = record(&w, 1, 1);
        with.cwd_identity = Some(FolderIdentity::of_inode(7, 42));
        let json = serde_json::to_value(&with).unwrap();
        assert_eq!(
            json["cwd_identity"],
            serde_json::json!({"dev": 7, "ino": 42})
        );
        assert_eq!(serde_json::from_value::<LaunchRecord>(json).unwrap(), with);
        let without = record(&w, 2, 1);
        let mut json = serde_json::to_value(&without).unwrap();
        assert!(json.get("cwd_identity").is_none(), "{json}");
        json["v"] = serde_json::json!(SCHEMA_VERSION);
        assert_eq!(
            serde_json::from_value::<LaunchRecord>(json).unwrap(),
            without
        );
        // PR #2660 fix22: the birth time and generation are additive too.
        let mut born = record(&w, 3, 1);
        born.cwd_identity = Some(FolderIdentity {
            born: Some((1_700_000_000, 5)),
            generation: Some(9),
            ..FolderIdentity::of_inode(7, 42)
        });
        let json = serde_json::to_value(&born).unwrap();
        assert_eq!(
            json["cwd_identity"],
            serde_json::json!({"dev": 7, "ino": 42, "born": [1_700_000_000, 5], "generation": 9})
        );
        assert_eq!(serde_json::from_value::<LaunchRecord>(json).unwrap(), born);
    }

    /// Issue #2781: the authoring kind is an additive field. Every kind is
    /// written under its wire name and read back; a record without one has
    /// no `authoring_kind` key, and a record written before it existed reads
    /// `None`; a kind from a later build, or `null`, reads `None` rather than
    /// failing the whole record.
    #[test]
    fn an_authoring_kind_is_an_additive_field() {
        use crate::authoring_seeds::AuthoringKind;
        let w = work();
        for kind in AuthoringKind::ALL {
            let mut with = record(&w, 1, 1);
            with.authoring_kind = Some(kind);
            let json = serde_json::to_value(&with).unwrap();
            assert_eq!(json["authoring_kind"], kind.as_str(), "{json}");
            assert_eq!(serde_json::from_value::<LaunchRecord>(json).unwrap(), with);
        }
        let without = record(&w, 2, 1);
        let json = serde_json::to_value(&without).unwrap();
        assert!(json.get("authoring_kind").is_none(), "{json}");
        assert_eq!(
            serde_json::from_value::<LaunchRecord>(json.clone()).unwrap(),
            without
        );
        for later in [
            serde_json::json!("a-kind-from-later"),
            serde_json::Value::Null,
        ] {
            let mut json = json.clone();
            json["authoring_kind"] = later;
            assert_eq!(
                serde_json::from_value::<LaunchRecord>(json).unwrap(),
                without
            );
        }
    }

    /// PR #2660 fix22 (fix20 audit B1), fix24 (fix22 audit S2): two
    /// identities with the same device and inode numbers are another
    /// directory only when every one of the birth time and the generation
    /// that both carry differs; a side without them (a fix20 record, a
    /// filesystem that reports neither) is compared by the numbers alone.
    #[test]
    fn a_reused_inode_number_is_another_directory_where_the_birth_or_generation_differs() {
        let plain = FolderIdentity::of_inode(7, 42);
        let at = |born: Option<(i64, u32)>, generation: Option<u64>| FolderIdentity {
            born,
            generation,
            ..plain
        };
        assert!(plain.same_directory(&plain));
        assert!(!plain.same_directory(&FolderIdentity::of_inode(7, 43)));
        assert!(!plain.same_directory(&FolderIdentity::of_inode(8, 42)));
        let both = at(Some((1, 2)), Some(3));
        assert!(both.same_directory(&both));
        // Another number is another directory, whatever else agrees.
        assert!(!both.same_directory(&FolderIdentity { ino: 43, ..both }));
        // Created again at the path with the inode number reused: both differ.
        assert!(!both.same_directory(&at(Some((1, 3)), Some(4))));
        // Edited in place: the generation alone (`chattr -v`), or the birth
        // time alone (settable on macOS); the other still agrees.
        assert!(both.same_directory(&at(Some((1, 2)), Some(4))));
        assert!(both.same_directory(&at(Some((1, 3)), Some(3))));
        // Only one field carried by both sides: it decides.
        assert!(!at(Some((1, 2)), None).same_directory(&at(Some((1, 3)), None)));
        assert!(!at(None, Some(3)).same_directory(&at(None, Some(4))));
        assert!(at(None, Some(3)).same_directory(&at(None, Some(3))));
        assert!(!both.same_directory(&at(None, Some(4))));
        assert!(both.same_directory(&at(Some((1, 2)), None)));
        assert!(!at(Some((1, 2)), Some(3)).same_directory(&at(Some((1, 3)), None)));
        // One side missing a field the other carries, and none carried by
        // both: the numbers decide.
        assert!(plain.same_directory(&both));
        assert!(both.same_directory(&plain));
        assert!(at(Some((1, 2)), None).same_directory(&at(None, Some(3))));
    }

    /// PR #2660 fix52 (Qodo, r4807783537): across a reboot that renumbers
    /// the device, a recorded identity is the current one when the inode
    /// number matches and every birth time and generation the record kept is
    /// the current value; with the same device it is exactly
    /// `same_directory`, which stays strict about the device.
    #[test]
    fn a_renumbered_device_is_the_same_directory_only_where_the_kept_fields_agree() {
        let plain = FolderIdentity::of_inode(7, 42);
        let at = |dev: u64, born: Option<(i64, u32)>, generation: Option<u64>| FolderIdentity {
            dev,
            born,
            generation,
            ..plain
        };
        let both = at(7, Some((1, 2)), Some(3));
        // The launch-time comparison still refuses another device.
        assert!(!both.same_directory(&at(8, Some((1, 2)), Some(3))));
        // Same device: the same answer as `same_directory`, fix24 included.
        assert!(both.same_directory_across_boots(&both));
        assert!(both.same_directory_across_boots(&at(7, Some((1, 2)), Some(4))));
        assert!(!both.same_directory_across_boots(&at(7, Some((1, 3)), Some(4))));
        // Another device, the same inode, every kept field the same.
        assert!(both.same_directory_across_boots(&at(8, Some((1, 2)), Some(3))));
        assert!(at(7, Some((1, 2)), None).same_directory_across_boots(&at(
            8,
            Some((1, 2)),
            Some(3)
        )));
        // Another device and one kept field differs: another directory (a
        // btrfs subvolume root, inode 256 like every other).
        assert!(!both.same_directory_across_boots(&at(8, Some((1, 3)), Some(3))));
        assert!(!both.same_directory_across_boots(&at(8, Some((1, 2)), Some(4))));
        // A kept field the current reading does not carry proves nothing.
        assert!(!both.same_directory_across_boots(&at(8, Some((1, 2)), None)));
        // Another inode number is another directory on any device.
        assert!(!both.same_directory_across_boots(&FolderIdentity {
            dev: 8,
            ino: 43,
            ..both
        }));
        // Residual: a record that kept neither field is matched by the inode
        // number alone across a device change.
        assert!(plain.same_directory_across_boots(&at(8, Some((1, 2)), Some(3))));
        assert!(plain.same_directory_across_boots(&FolderIdentity::of_inode(8, 42)));
        assert!(!plain.same_directory_across_boots(&FolderIdentity::of_inode(8, 43)));
    }

    /// PR #2660 fix53: two recorded identities on different devices are one
    /// directory only when both kept no birth time or generation, or they
    /// share a kept field and every field both kept agrees, in either order;
    /// on one device it is exactly `same_directory`.
    #[test]
    fn two_recorded_identities_across_a_device_change_agree_on_shared_kept_fields() {
        let at = |dev: u64, born: Option<(i64, u32)>, generation: Option<u64>| FolderIdentity {
            born,
            generation,
            ..FolderIdentity::of_inode(dev, 42)
        };
        let both_ways = |a: FolderIdentity, b: FolderIdentity| {
            let forward = a.same_recorded_directory_across_boots(&b);
            assert_eq!(
                forward,
                b.same_recorded_directory_across_boots(&a),
                "symmetric: {a:?} against {b:?}"
            );
            forward
        };
        // One side kept fields the other lacks entirely: refused.
        assert!(!both_ways(at(7, Some((1, 2)), None), at(8, None, None)));
        assert!(!both_ways(at(7, None, Some(3)), at(8, None, None)));
        assert!(!both_ways(at(7, Some((1, 2)), Some(3)), at(8, None, None)));
        // No field both kept: refused.
        assert!(!both_ways(at(7, Some((1, 2)), None), at(8, None, Some(3))));
        // Shared kept fields agree: accepted, born-only against both included.
        assert!(both_ways(
            at(7, Some((1, 2)), None),
            at(8, Some((1, 2)), Some(3))
        ));
        assert!(both_ways(
            at(7, Some((1, 2)), Some(3)),
            at(8, Some((1, 2)), Some(3))
        ));
        assert!(both_ways(
            at(7, None, Some(3)),
            at(8, Some((1, 2)), Some(3))
        ));
        // A shared kept field that differs: refused.
        assert!(!both_ways(
            at(7, Some((1, 2)), Some(3)),
            at(8, Some((1, 3)), Some(3))
        ));
        assert!(!both_ways(
            at(7, Some((1, 2)), Some(3)),
            at(8, Some((1, 2)), Some(4))
        ));
        assert!(!both_ways(
            at(7, Some((1, 2)), None),
            at(8, Some((1, 3)), Some(3))
        ));
        // The residual: neither kept a field, so the inode number decides.
        assert!(both_ways(at(7, None, None), at(8, None, None)));
        assert!(!both_ways(
            at(7, None, None),
            FolderIdentity::of_inode(8, 43)
        ));
        // Another inode number is another directory, whatever was kept.
        assert!(!both_ways(
            at(7, Some((1, 2)), Some(3)),
            FolderIdentity {
                ino: 43,
                ..at(8, Some((1, 2)), Some(3))
            }
        ));
        // The same device: exactly `same_directory`, fix24 and the numbers-only
        // residual included.
        for (a, b) in [
            (at(7, Some((1, 2)), Some(3)), at(7, Some((1, 2)), Some(4))),
            (at(7, Some((1, 2)), Some(3)), at(7, Some((1, 3)), Some(4))),
            (at(7, Some((1, 2)), None), at(7, None, None)),
            (at(7, None, None), at(7, None, None)),
        ] {
            assert_eq!(both_ways(a, b), a.same_directory(&b), "{a:?} against {b:?}");
        }
    }

    /// PR #2660 fix22 (fix20 audit B1), on the real filesystem: a directory
    /// deleted and created again at its path is another directory, even
    /// when it is given the deleted one's inode numbers, wherever the
    /// filesystem reports a birth time or a generation. The temporary
    /// directory's filesystem decides which: one that reports neither is
    /// named, and the numbers alone are compared there.
    #[cfg(unix)]
    #[test]
    fn a_directory_created_again_at_its_path_is_not_the_one_deleted() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("project");
        std::fs::create_dir(&dir).unwrap();
        let first = FolderIdentity::of_path(&dir).unwrap();
        assert!(first.same_directory(&FolderIdentity::of_path(&dir).unwrap()));
        std::fs::remove_dir(&dir).unwrap();
        // A nanosecond birth time can coincide only within one tick.
        std::thread::sleep(std::time::Duration::from_millis(2));
        std::fs::create_dir(&dir).unwrap();
        let second = FolderIdentity::of_path(&dir).unwrap();
        // As a filesystem reusing the inode would hand it out.
        let reused = FolderIdentity {
            dev: first.dev,
            ino: first.ino,
            ..second
        };
        if first.born.is_none() && first.generation.is_none() {
            eprintln!(
                "this filesystem reports no birth time and no generation: a reused inode \
                 number cannot be told apart here"
            );
            assert!(first.same_directory(&reused));
        } else {
            assert!(
                !first.same_directory(&reused),
                "{first:?} must not match {reused:?}"
            );
        }
        // Not a directory: no identity.
        std::fs::write(root.path().join("file"), "x").unwrap();
        assert_eq!(FolderIdentity::of_path(&root.path().join("file")), None);
        assert_eq!(FolderIdentity::of_path(&root.path().join("missing")), None);
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_record_round_trips_owner_only_with_every_field() {
        let state = tempfile::tempdir().unwrap();
        let w = work();
        let r = record(&w, 7, 42);
        write(state.path(), &r).unwrap();
        let dir = state.path().join(DIR_NAME);
        let path = dir.join("0123abcd-7.json");
        #[cfg(unix)]
        {
            assert_eq!(mode(&dir), 0o700);
            assert_eq!(mode(&path), 0o600);
        }
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for field in [
            "v",
            "work",
            "attempt",
            "command",
            "shell",
            "agent_type",
            "cwd",
            "name",
            "role",
            "orchestration",
            "orchestration_id",
            "ts_ms",
        ] {
            assert!(json.get(field).is_some(), "{field} missing: {json}");
        }
        assert_eq!(json["shell"], serde_json::Value::Null);
        assert_eq!(json["agent_type"], "claude_code");
        assert_eq!(read_all(state.path()).unwrap(), vec![r]);
    }

    #[test]
    fn a_rewrite_replaces_the_record_and_leaves_no_temporary_file() {
        let state = tempfile::tempdir().unwrap();
        let w = work();
        write(state.path(), &record(&w, 1, 1)).unwrap();
        let mut newer = record(&w, 1, 2);
        newer.name = Some("renamed".into());
        write(state.path(), &newer).unwrap();
        let names: Vec<String> = std::fs::read_dir(state.path().join(DIR_NAME))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, ["0123abcd-1.json"]);
        assert_eq!(read_all(state.path()).unwrap(), vec![newer]);
    }

    /// A crash between creating the temporary file and the rename leaves a
    /// `.pending-` file, never a half record at the real name: the reader
    /// skips it, as it skips a corrupt record without hiding the others.
    #[test]
    fn a_reader_skips_temporary_and_corrupt_files() {
        let state = tempfile::tempdir().unwrap();
        let w = work();
        let good = record(&w, 3, 3);
        write(state.path(), &good).unwrap();
        let dir = state.path().join(DIR_NAME);
        std::fs::write(dir.join(".pending-00-0123abcd-4.json"), b"{\"v\":1,").unwrap();
        std::fs::write(dir.join("0123abcd-5.json"), b"{not json").unwrap();
        assert_eq!(read_all(state.path()).unwrap(), vec![good]);
    }

    #[test]
    fn no_directory_is_no_records() {
        let state = tempfile::tempdir().unwrap();
        assert!(read_all(state.path()).unwrap().is_empty());
        assert!(!state.path().join(DIR_NAME).exists());
    }

    #[test]
    fn prune_keeps_what_the_journal_holds_and_what_is_young() {
        let state = tempfile::tempdir().unwrap();
        let grace = u64::try_from(PRUNE_GRACE.as_millis()).unwrap();
        let now = 10 * grace;
        let (kept_work, gone_work) = (work(), work());
        let in_journal = record(&kept_work, 1, 0);
        let forgotten_old = record(&gone_work, 2, now - grace - 1);
        let forgotten_young = record(&gone_work, 3, now - grace + 1);
        for r in [&in_journal, &forgotten_old, &forgotten_young] {
            write(state.path(), r).unwrap();
        }
        let journal: HashSet<WorkId> = [kept_work].into_iter().collect();

        // A truncated read removes nothing, whatever the age.
        let report = prune(
            state.path(),
            &journal,
            true,
            now,
            |_| true,
            &PruneWindow::new(),
        )
        .unwrap();
        assert!(report.skipped_truncated);
        assert_eq!(read_all(state.path()).unwrap().len(), 3);

        let report = prune(
            state.path(),
            &journal,
            false,
            now,
            |_| true,
            &PruneWindow::new(),
        )
        .unwrap();
        assert_eq!((report.removed, report.kept), (1, 2));
        let mut left: Vec<String> = read_all(state.path())
            .unwrap()
            .into_iter()
            .map(|r| r.attempt.to_string())
            .collect();
        left.sort();
        assert_eq!(left, ["0123abcd/1", "0123abcd/3"]);
    }

    /// A5: a record of another schema version, or filed under a name that is
    /// not its attempt's, is skipped and counted, not returned.
    #[test]
    fn a_reader_skips_and_counts_other_versions_and_misfiled_records() {
        let state = tempfile::tempdir().unwrap();
        let w = work();
        let good = record(&w, 1, 1);
        write(state.path(), &good).unwrap();
        let dir = state.path().join(DIR_NAME);
        let mut newer = record(&w, 2, 2);
        newer.v = SCHEMA_VERSION + 1;
        std::fs::write(
            dir.join("0123abcd-2.json"),
            serde_json::to_vec(&newer).unwrap(),
        )
        .unwrap();
        // Attempt 3's record, filed under attempt 4's name.
        std::fs::write(
            dir.join("0123abcd-4.json"),
            serde_json::to_vec(&record(&w, 3, 3)).unwrap(),
        )
        .unwrap();
        let read = read_all_with_stats(state.path()).unwrap();
        assert_eq!(read.records, vec![good.clone()]);
        assert_eq!(read.skipped, 2);
        assert_eq!(read_all(state.path()).unwrap(), vec![good]);
    }

    /// R6/A4: a temporary file a crash left behind is removed once the run its
    /// name carries is not live, and one of a live run (a writer that may
    /// still be writing it) is kept; a dotfile of any other shape is never
    /// touched. It happens whether or not the journal read was complete.
    #[test]
    fn crash_left_temporary_files_of_dead_runs_are_removed() {
        let state = tempfile::tempdir().unwrap();
        write(state.path(), &record(&work(), 1, 1)).unwrap();
        let dir = state.path().join(DIR_NAME);
        let dead = ".pending-0123456789abcdef-deadrun-4.json";
        let live = ".pending-fedcba9876543210-liverun-5.json";
        let others = [
            ".pending-0123456789abcdef-deadrun-4.txt",
            ".pending-0123-deadrun-4.json",
            ".pending-0123456789abcdef-deadrun-x.json",
            ".something-deadrun-4.json",
        ];
        for name in std::iter::once(&dead).chain([&live]).chain(others.iter()) {
            std::fs::write(dir.join(name), b"{\"v\":1,").unwrap();
        }
        // An upper-case nonce is not a name `write` makes. Checked on the
        // name, not on disk: on a case-insensitive filesystem (macOS's
        // default) it is the same file as `dead`.
        assert_eq!(
            pending_run(".pending-0123456789ABCDEF-deadrun-4.json"),
            None,
            "an upper-case nonce is not a temporary record name"
        );
        let is_live = |run: &str| run == "liverun";
        let report = prune(
            state.path(),
            &HashSet::new(),
            true,
            0,
            is_live,
            &PruneWindow::new(),
        )
        .unwrap();
        assert_eq!(report.pending_removed, 1);
        assert!(
            !dir.join(dead).exists(),
            "the dead run's temporary file is gone"
        );
        assert!(
            dir.join(live).exists(),
            "a live writer's temporary file is kept"
        );
        for name in others {
            assert!(
                dir.join(name).exists(),
                "{name} is not a temporary record name"
            );
        }
        assert_eq!(
            read_all(state.path()).unwrap().len(),
            1,
            "records untouched"
        );
    }

    /// The temporary name `write` makes is one `prune` recognises, with the
    /// writer's run.
    #[test]
    fn the_temporary_name_carries_the_run() {
        let attempt = AttemptId::new("0123abcd", 12).unwrap();
        let name = format!(
            "{TEMP_PREFIX}{}-{}",
            "a".repeat(NONCE_HEX),
            file_name(&attempt).unwrap()
        );
        assert_eq!(pending_run(&name), Some("0123abcd"));
    }

    #[test]
    fn a_file_name_is_one_plain_component() {
        let attempt = AttemptId::new("0123abcd", 12).unwrap();
        assert_eq!(file_name(&attempt).as_deref(), Some("0123abcd-12.json"));
    }

    /// F5: a listing cut short at its limit says so: the stats read flags
    /// `truncated` and answers the part it read, `read_all` answers an
    /// error instead of a partial set, and a store that fits is complete.
    #[test]
    fn a_listing_past_its_limit_says_it_is_incomplete() {
        let state = tempfile::tempdir().unwrap();
        let w = work();
        for agent in 1..=5 {
            write(state.path(), &record(&w, agent, agent)).unwrap();
        }
        let partial = read_limited(state.path(), 3).unwrap();
        assert!(partial.truncated);
        assert_eq!((partial.records.len(), partial.skipped), (3, 0));
        assert!(read_all_limited(state.path(), 3).is_err());
        let whole = read_limited(state.path(), 5).unwrap();
        assert!(!whole.truncated, "exactly the limit is complete");
        assert_eq!(whole.records.len(), 5);
        assert_eq!(read_all_limited(state.path(), 5).unwrap().len(), 5);
        assert_eq!(read_all(state.path()).unwrap().len(), 5);
    }

    /// F5: successive windows of a capped listing cover every entry once.
    #[test]
    fn successive_windows_cover_the_whole_store() {
        let state = tempfile::tempdir().unwrap();
        let w = work();
        for agent in 1..=7 {
            write(state.path(), &record(&w, agent, agent)).unwrap();
        }
        let dir = open_dir(state.path(), false).unwrap();
        let mut seen = Vec::new();
        let mut skip = 0;
        loop {
            let listing = list_names(&dir, skip, 3).unwrap();
            seen.extend(listing.names);
            if !listing.truncated {
                break;
            }
            skip += 3;
        }
        seen.sort();
        let mut all = list_names(&dir, 0, usize::MAX).unwrap().names;
        all.sort();
        assert_eq!(seen, all);
        assert_eq!(all.len(), 7);
    }

    /// F5: pending cleanup makes progress across capped listings. With 100
    /// records that stay (the journal holds their work) and one crash-left
    /// temporary file of a dead run, a prune whose window is two entries
    /// wide reports its listing truncated and, over successive calls,
    /// reaches and removes the temporary file; no record is removed. (A
    /// prune that listed the same first window every call would reach it
    /// only if the directory happened to list it first.)
    #[test]
    fn pending_cleanup_advances_past_a_capped_listing() {
        let state = tempfile::tempdir().unwrap();
        let w = work();
        for agent in 1..=100 {
            write(state.path(), &record(&w, agent, 0)).unwrap();
        }
        let dir = state.path().join(DIR_NAME);
        let dead = ".pending-0123456789abcdef-deadrun-4.json";
        std::fs::write(dir.join(dead), b"{").unwrap();
        let journal: HashSet<WorkId> = [w].into_iter().collect();
        let window = PruneWindow::new();
        let mut truncated_seen = false;
        let mut calls = 0;
        while dir.join(dead).exists() {
            assert!(calls < 60, "the temporary file was never reached");
            let report =
                prune_limited(state.path(), &journal, false, 0, |_| false, &window, 2).unwrap();
            truncated_seen |= report.listing_truncated;
            assert_eq!(report.removed, 0);
            calls += 1;
        }
        assert!(truncated_seen);
        assert_eq!(read_all(state.path()).unwrap().len(), 100);
    }
}
