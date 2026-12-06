//! The eval's work base and run directories (issue #2664).
//!
//! On Unix the base is resolved from `/` downward, one component at a time,
//! each opened with `openat(parent, name, O_DIRECTORY | O_NOFOLLOW)` relative
//! to the descriptor of its already-checked parent and checked with `fstat`
//! on the descriptor just opened, so a check describes the directory that
//! descriptor then holds. The run directory and its `site/` and `home/` are
//! created mode 0700 with `mkdirat` within the held parent, and cleanup
//! removes them relative to the held parent with a remover that never
//! traverses a symlink (`fstatat(AT_SYMLINK_NOFOLLOW)`, `openat(O_NOFOLLOW)`,
//! `unlinkat`). It refuses a tree nested more than [`MAX_REMOVE_DEPTH`]
//! directories deep and lists a directory at most [`REMOVE_BATCH`] names at a
//! time. Removing the whole run first compares the directory now at the run's
//! name with the held run descriptor (device and inode) and removes nothing
//! there when they differ. These are POSIX `*at` calls that Linux and macOS
//! both provide, so macOS takes the same code. The resolver reads nothing
//! under `/proc` (the eval's separate tmpfs check reads
//! `/proc/self/mountinfo` on Linux).
//!
//! On macOS each directory the resolver checks (every ancestor, the base, the
//! run directory, its `home/` and `site/`), and the credential copy, must also
//! carry no extended ACL entry that allows anything: any `ACL_EXTENDED_ALLOW`
//! entry is refused, whoever it names and whatever it grants, because such an
//! entry can give another user rights the mode bits do not show, deletion
//! past the sticky bit included. Deny-only ACLs are accepted (macOS home
//! folders carry `everyone deny delete`), and an ACL that cannot be read is
//! refused. Other platforms' ACL models are not checked; on Linux the rights a
//! POSIX ACL grants named users and groups are limited by its mask, which
//! `stat` reports as the group mode bits, so the mode checks see a grant of
//! write as group write.
//!
//! The callbacks (seeding the credential, writing the site, the agent's HOME
//! and working directory) are handed ordinary pathnames, because a spawned
//! CLI needs one. Those pathnames are the resolved path of the checked chain,
//! and [`RunDir::verify_path`] confirms before the credential is copied that
//! the pathname leads to the run directory the descriptors hold. After that
//! check the pathnames rely on the protected chain: every directory on the
//! path is one only root or the effective user can rename entries in (or a
//! sticky one whose relevant entry is theirs), so another local user cannot
//! redirect them. Root, the same user and a change of mount namespace can
//! still rename or replace entries while the eval runs and so redirect those
//! pathnames. Cleanup is not redirected through a symlink even then, and it
//! leaves a directory swapped in at the run's name alone; the final `rmdir`
//! of that name could still remove an empty directory swapped in after the
//! comparison, and a bind mount inside the run (which needs root) is not
//! detected.
//!
//! Other platforms keep a path-based fallback with none of these checks: no
//! held descriptors, no ownership, mode or ACL checks, and no requested mode.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// What the inspected object is, for [`Hooks::uid`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A directory above the base (`/` included).
    Ancestor,
    /// A symlink met on the way to the base.
    Symlink,
    /// The base itself.
    Base,
}

/// What `fstat`/`fstatat` reported for an inspected object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Observed {
    pub uid: u32,
    pub dev: u64,
    pub ino: u64,
}

/// Injection points for tests. Production uses [`Hooks::production`].
pub(crate) struct Hooks<'a> {
    /// The owner uid to judge `path` by, given what the held descriptor (or,
    /// for a symlink, `fstatat` under the held parent) reported. Production
    /// returns `observed.uid`; a test can present a foreign owner without
    /// `chown`, interpreting the same observation.
    pub uid: &'a mut dyn FnMut(&Path, Kind, &Observed) -> Result<u32, String>,
    /// Called after each step: a component opened and checked, a symlink read,
    /// and the run directory allocated (with its path). A test performs a
    /// rename or a retarget here to interleave with the walk.
    pub after_step: &'a mut dyn FnMut(&Path),
}

impl Hooks<'_> {
    /// Run `f` with the production hooks.
    pub(crate) fn production<T>(f: impl FnOnce(&mut Hooks<'_>) -> T) -> T {
        let mut uid = |_: &Path, _: Kind, observed: &Observed| Ok(observed.uid);
        let mut after_step = |_: &Path| {};
        f(&mut Hooks {
            uid: &mut uid,
            after_step: &mut after_step,
        })
    }
}

/// The checked work base.
pub(crate) struct Base {
    /// The resolved path of the checked chain, without symlinks.
    pub path: PathBuf,
    #[cfg(unix)]
    fd: std::os::fd::OwnedFd,
}

/// One run's private directory under a [`Base`].
pub(crate) struct RunDir {
    pub path: PathBuf,
    name: OsString,
    #[cfg(unix)]
    base_fd: std::os::fd::OwnedFd,
    #[cfg(unix)]
    fd: std::os::fd::OwnedFd,
}

#[cfg(unix)]
pub(crate) use unix::open_base;

#[cfg(not(unix))]
pub(crate) use fallback::open_base;

/// Names tried when allocating a run directory before giving up: each one is
/// fresh (a per-process counter), so meeting this many taken names means
/// something else is creating them.
const MAX_RUN_ATTEMPTS: u32 = 64;

/// The deepest a directory may sit below the directory cleanup removes (the
/// run directory, or its `home/`), counted in directories: deeper trees are
/// left in place with an error instead of being recursed into.
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) const MAX_REMOVE_DEPTH: usize = 256;

/// The most names cleanup reads from one directory before removing them and
/// reading again.
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) const REMOVE_BATCH: usize = 256;

/// The most entries cleanup removes from one directory: past it something is
/// refilling the directory, and cleanup stops with an error.
#[cfg_attr(not(unix), allow(dead_code))]
const MAX_REMOVED_PER_DIR: usize = 1 << 20;

/// The tag of one entry of an extended (macOS) access-control list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) enum AclEntry {
    /// `ACL_EXTENDED_ALLOW`.
    Allow,
    /// `ACL_EXTENDED_DENY`.
    Deny,
    /// Any other tag, refused because its meaning is unknown here.
    Other(i32),
}

/// What reading an object's extended access-control list found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) enum AclRead {
    /// The object has no extended ACL.
    Absent,
    /// The object's ACL entries, by tag.
    Entries(Vec<AclEntry>),
    /// The ACL could not be read, for a reason other than there being none.
    Unreadable(String),
}

/// Decide whether an object's ACL keeps it as private as its mode bits say.
/// `subject` names the object in the error ("the work dir /x"), and `path`
/// is what `chmod -N` should be given. Any allow entry is refused, whoever it
/// names and whatever rights it grants (deliberately stricter than judging
/// each grant), as is an entry of an unknown kind and an ACL that cannot be
/// read; no ACL, and an ACL of deny entries only, are accepted.
// Called only on macOS, where an ACL is read, and by the tests.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn judge_acl(subject: &str, path: &Path, read: &AclRead) -> Result<(), String> {
    match read {
        AclRead::Absent => Ok(()),
        AclRead::Entries(entries) if entries.iter().all(|e| *e == AclEntry::Deny) => Ok(()),
        AclRead::Entries(_) => Err(format!(
            "{subject} has an access-control list that grants rights beyond its mode bits; \
             remove it (`chmod -N {}`) or pass another --work-dir",
            path.display()
        )),
        AclRead::Unreadable(e) => Err(format!(
            "cannot read the access-control list of {} ({e}), so cannot tell whether it \
             grants rights beyond its mode bits; pass another --work-dir",
            path.display()
        )),
    }
}

/// Refuse the object `fd` refers to when its ACL grants rights beyond its
/// mode bits ([`judge_acl`]). Only macOS's extended ACLs are read; on other
/// Unix platforms this accepts every object.
#[cfg(unix)]
pub(crate) fn check_acl(
    fd: std::os::fd::BorrowedFd<'_>,
    subject: &str,
    path: &Path,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        judge_acl(subject, path, &macos_acl::read(fd))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (fd, subject, path);
        Ok(())
    }
}

/// Reading an extended ACL through a held descriptor, declared from Apple's
/// `<sys/acl.h>` because the `libc` crate does not carry these.
#[cfg(target_os = "macos")]
mod macos_acl {
    use super::{AclEntry, AclRead};
    use std::ffi::{c_int, c_void};
    use std::io;
    use std::os::fd::{AsRawFd, BorrowedFd};

    // `acl_type_t`, `acl_entry_id_t` and `acl_tag_t` values from <sys/acl.h>.
    const ACL_TYPE_EXTENDED: c_int = 0x0000_0100;
    const ACL_FIRST_ENTRY: c_int = 0;
    const ACL_NEXT_ENTRY: c_int = -1;
    const ACL_EXTENDED_ALLOW: c_int = 1;
    const ACL_EXTENDED_DENY: c_int = 2;
    /// `ACL_MAX_ENTRIES`: an ACL reporting more is treated as unreadable.
    const ACL_MAX_ENTRIES: usize = 128;

    // `acl_t` and `acl_entry_t` are opaque pointers; the enums are int-sized.
    unsafe extern "C" {
        fn acl_get_fd_np(fd: c_int, acl_type: c_int) -> *mut c_void;
        fn acl_get_entry(acl: *mut c_void, entry_id: c_int, entry_p: *mut *mut c_void) -> c_int;
        fn acl_get_tag_type(entry: *mut c_void, tag_type_p: *mut c_int) -> c_int;
        fn acl_free(obj_p: *mut c_void) -> c_int;
    }

    /// The extended ACL of the object `fd` refers to. "No ACL" is
    /// `acl_get_fd_np` failing with `ENOENT`; any other failure is
    /// [`AclRead::Unreadable`]. `acl_get_entry` reports the end of the list
    /// as `-1` with `EINVAL` (Apple's man page), which is read as the end.
    pub(super) fn read(fd: BorrowedFd<'_>) -> AclRead {
        // SAFETY: a valid descriptor; the result is null or an ACL freed below.
        let acl = unsafe { acl_get_fd_np(fd.as_raw_fd(), ACL_TYPE_EXTENDED) };
        if acl.is_null() {
            let e = io::Error::last_os_error();
            return if e.raw_os_error() == Some(libc::ENOENT) {
                AclRead::Absent
            } else {
                AclRead::Unreadable(e.to_string())
            };
        }
        let mut entries = Vec::new();
        let mut entry_id = ACL_FIRST_ENTRY;
        let read = loop {
            if entries.len() > ACL_MAX_ENTRIES {
                break AclRead::Unreadable(format!("more than {ACL_MAX_ENTRIES} entries"));
            }
            let mut entry: *mut c_void = std::ptr::null_mut();
            // SAFETY: `acl` is the live ACL from above and `entry` an
            // out-pointer of the right type.
            if unsafe { acl_get_entry(acl, entry_id, &mut entry) } != 0 {
                let e = io::Error::last_os_error();
                break if e.raw_os_error() == Some(libc::EINVAL) {
                    AclRead::Entries(entries)
                } else {
                    AclRead::Unreadable(e.to_string())
                };
            }
            if entry.is_null() {
                break AclRead::Unreadable("acl_get_entry returned no entry".into());
            }
            entry_id = ACL_NEXT_ENTRY;
            let mut tag: c_int = 0;
            // SAFETY: `entry` belongs to the live `acl`; `tag` is an
            // int-sized out-parameter.
            if unsafe { acl_get_tag_type(entry, &mut tag) } != 0 {
                break AclRead::Unreadable(io::Error::last_os_error().to_string());
            }
            entries.push(match tag {
                ACL_EXTENDED_ALLOW => AclEntry::Allow,
                ACL_EXTENDED_DENY => AclEntry::Deny,
                other => AclEntry::Other(other),
            });
        };
        // SAFETY: `acl` came from acl_get_fd_np and is freed once.
        unsafe { acl_free(acl) };
        read
    }
}

#[cfg(unix)]
mod unix {
    use super::{
        Base, Hooks, Kind, MAX_REMOVE_DEPTH, MAX_REMOVED_PER_DIR, MAX_RUN_ATTEMPTS, Observed,
        REMOVE_BATCH, RunDir, check_acl,
    };
    use std::collections::VecDeque;
    use std::ffi::{CStr, CString, OsStr, OsString};
    use std::io;
    use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::path::{Component, Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Symlinks followed while resolving one base, as the kernel's limit.
    const MAX_SYMLINKS: usize = 40;

    fn cstr(name: &OsStr) -> io::Result<CString> {
        CString::new(name.as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
    }

    fn cvt(result: libc::c_int) -> io::Result<libc::c_int> {
        if result == -1 {
            Err(io::Error::last_os_error())
        } else {
            Ok(result)
        }
    }

    /// `openat(dir, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)`.
    fn open_dir_at(dir: BorrowedFd<'_>, name: &OsStr) -> io::Result<OwnedFd> {
        let name = cstr(name)?;
        // SAFETY: a valid descriptor and a NUL-terminated name; no O_CREAT, so
        // no mode argument is read.
        let fd = cvt(unsafe {
            libc::openat(
                dir.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        })?;
        // SAFETY: openat just returned this descriptor, owned by nobody else.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    fn open_root() -> io::Result<OwnedFd> {
        // SAFETY: a NUL-terminated literal path; no O_CREAT.
        let fd = cvt(unsafe {
            libc::open(
                c"/".as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )
        })?;
        // SAFETY: open just returned this descriptor, owned by nobody else.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    fn mkdir_at(dir: BorrowedFd<'_>, name: &OsStr) -> io::Result<()> {
        let name = cstr(name)?;
        // SAFETY: a valid descriptor and a NUL-terminated name.
        cvt(unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o700) }).map(drop)
    }

    fn fstat(fd: BorrowedFd<'_>) -> io::Result<libc::stat> {
        // SAFETY: a zeroed stat is a valid out-buffer for fstat.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: a valid descriptor and a stat-sized buffer.
        cvt(unsafe { libc::fstat(fd.as_raw_fd(), &mut st) })?;
        Ok(st)
    }

    fn lstat_at(dir: BorrowedFd<'_>, name: &OsStr) -> io::Result<libc::stat> {
        let name = cstr(name)?;
        // SAFETY: a zeroed stat is a valid out-buffer for fstatat.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: a valid descriptor, a NUL-terminated name and a stat-sized
        // buffer; AT_SYMLINK_NOFOLLOW inspects a symlink itself.
        cvt(unsafe {
            libc::fstatat(
                dir.as_raw_fd(),
                name.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        })?;
        Ok(st)
    }

    fn readlink_at(dir: BorrowedFd<'_>, name: &OsStr) -> io::Result<PathBuf> {
        let name = cstr(name)?;
        let mut buf = vec![0u8; libc::PATH_MAX as usize + 1];
        // SAFETY: a valid descriptor, a NUL-terminated name and a buffer of
        // the length passed.
        let n = unsafe {
            libc::readlinkat(
                dir.as_raw_fd(),
                name.as_ptr(),
                buf.as_mut_ptr().cast(),
                buf.len(),
            )
        };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        let n = n as usize;
        if n >= buf.len() {
            return Err(io::Error::other("symlink target too long"));
        }
        buf.truncate(n);
        Ok(PathBuf::from(OsString::from_vec(buf)))
    }

    fn unlink_at(dir: BorrowedFd<'_>, name: &OsStr, flags: libc::c_int) -> io::Result<()> {
        let name = cstr(name)?;
        // SAFETY: a valid descriptor and a NUL-terminated name.
        cvt(unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), flags) }).map(drop)
    }

    fn is_type(st: &libc::stat, kind: libc::mode_t) -> bool {
        st.st_mode & libc::S_IFMT == kind
    }

    // `mode_t` is u16 and `dev_t` i32 on macOS, so these casts are not
    // no-ops on every Unix this compiles for.
    #[allow(clippy::unnecessary_cast)]
    fn mode(st: &libc::stat) -> u32 {
        st.st_mode as u32 & 0o7777
    }

    #[allow(clippy::unnecessary_cast)]
    fn observed(st: &libc::stat) -> Observed {
        Observed {
            uid: st.st_uid,
            dev: st.st_dev as u64,
            ino: st.st_ino as u64,
        }
    }

    fn euid() -> u32 {
        // SAFETY: geteuid takes no arguments and cannot fail.
        unsafe { libc::geteuid() }
    }

    /// Up to `limit` names in the directory `fd` refers to, read from its
    /// start, `.` and `..` left out.
    fn entries(fd: BorrowedFd<'_>, limit: usize) -> io::Result<Vec<OsString>> {
        // fdopendir takes ownership of the descriptor it is given, so give it
        // a duplicate and keep `fd`.
        let dup: RawFd = cvt(unsafe {
            // SAFETY: duplicating a valid descriptor, close-on-exec.
            libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0)
        })?;
        // SAFETY: `dup` is a fresh descriptor this function owns.
        let dir = unsafe { libc::fdopendir(dup) };
        if dir.is_null() {
            let e = io::Error::last_os_error();
            // SAFETY: fdopendir failed, so `dup` is still ours to close.
            unsafe { libc::close(dup) };
            return Err(e);
        }
        // The duplicate shares the file offset with `fd`, which an earlier
        // listing left at its end: start over.
        // SAFETY: `dir` is a valid DIR stream.
        unsafe { libc::rewinddir(dir) };
        let mut names = Vec::new();
        while names.len() < limit {
            // SAFETY: `dir` is a valid DIR stream until closedir below. An
            // error ends the listing like its end does; the unlinkat of the
            // directory then fails with ENOTEMPTY and reports it.
            let entry = unsafe { libc::readdir(dir) };
            if entry.is_null() {
                break;
            }
            // SAFETY: readdir returned a valid entry whose d_name is
            // NUL-terminated; it is copied before the next readdir.
            let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
            let bytes = name.to_bytes();
            if bytes != b"." && bytes != b".." {
                names.push(OsString::from_vec(bytes.to_vec()));
            }
        }
        // SAFETY: closing the stream fdopendir opened (and its descriptor).
        unsafe { libc::closedir(dir) };
        Ok(names)
    }

    /// Remove `name` under `dir` and, when it is a directory, everything in
    /// it, without following a symlink anywhere: a symlink is unlinked, never
    /// entered, and every directory is opened with `O_NOFOLLOW` relative to
    /// its parent's descriptor. A directory more than [`MAX_REMOVE_DEPTH`]
    /// levels below `name` is not entered: the removal stops with an error and
    /// leaves the tree above it in place.
    pub(super) fn remove_at(dir: BorrowedFd<'_>, name: &OsStr) -> io::Result<()> {
        remove_at_depth(dir, name, 0)
    }

    /// [`remove_at`] for an entry `depth` directories below the top.
    fn remove_at_depth(dir: BorrowedFd<'_>, name: &OsStr, depth: usize) -> io::Result<()> {
        let st = lstat_at(dir, name)?;
        if !is_type(&st, libc::S_IFDIR) {
            return unlink_at(dir, name, 0);
        }
        if depth > MAX_REMOVE_DEPTH {
            return Err(io::Error::other(format!(
                "it holds directories nested more than {MAX_REMOVE_DEPTH} levels deep, so the \
                 deepest were not entered and the tree is left in place"
            )));
        }
        let child = open_dir_at(dir, name)?;
        remove_contents(child.as_fd(), depth)?;
        drop(child);
        unlink_at(dir, name, libc::AT_REMOVEDIR)
    }

    /// Remove everything in the directory `dir` (itself `depth` levels below
    /// the top), reading at most [`REMOVE_BATCH`] names at a time.
    fn remove_contents(dir: BorrowedFd<'_>, depth: usize) -> io::Result<()> {
        let mut removed = 0;
        loop {
            let batch = entries(dir, REMOVE_BATCH)?;
            if batch.is_empty() {
                return Ok(());
            }
            for entry in batch {
                removed += 1;
                if removed > MAX_REMOVED_PER_DIR {
                    return Err(io::Error::other(format!(
                        "a directory in it kept filling past {MAX_REMOVED_PER_DIR} entries"
                    )));
                }
                remove_at_depth(dir, &entry, depth + 1)?;
            }
        }
    }

    /// Check a directory above the base: owned by root or `me` and, if group-
    /// or other-writable, sticky; otherwise another user could rename the
    /// entry below it.
    fn check_ancestor(
        base: &Path,
        path: &Path,
        fd: &OwnedFd,
        me: u32,
        hooks: &mut Hooks<'_>,
    ) -> Result<(), String> {
        let st =
            fstat(fd.as_fd()).map_err(|e| format!("cannot inspect {}: {e}", path.display()))?;
        let uid = (hooks.uid)(path, Kind::Ancestor, &observed(&st))?;
        let mode = mode(&st);
        let foreign = uid != 0 && uid != me;
        let unprotected = mode & 0o022 != 0 && mode & 0o1000 == 0;
        if foreign || unprotected || !is_type(&st, libc::S_IFDIR) {
            return Err(format!(
                "the work dir {} sits under {} (owner uid {uid}, mode {mode:o}), where another \
                 user could replace it; pass a --work-dir under a directory only you or root can \
                 change (not group-writable), or under a sticky one such as /var/tmp",
                base.display(),
                path.display(),
            ));
        }
        check_acl(
            fd.as_fd(),
            &format!("{}, above the work dir {},", path.display(), base.display()),
            path,
        )
    }

    /// Check the base itself: a directory owned by `me`, not group- or
    /// other-writable.
    fn check_base(
        base: &Path,
        path: &Path,
        fd: &OwnedFd,
        me: u32,
        hooks: &mut Hooks<'_>,
    ) -> Result<(), String> {
        let st =
            fstat(fd.as_fd()).map_err(|e| format!("cannot inspect {}: {e}", path.display()))?;
        if !is_type(&st, libc::S_IFDIR) {
            return Err(format!(
                "the work dir {} is not a directory",
                base.display()
            ));
        }
        let uid = (hooks.uid)(path, Kind::Base, &observed(&st))?;
        if uid != me {
            return Err(format!(
                "the work dir {} is owned by uid {uid}, not by you (uid {me}); pass a \
                 --work-dir of your own",
                base.display()
            ));
        }
        let mode = mode(&st);
        if mode & 0o022 != 0 {
            return Err(format!(
                "the work dir {} is group- or other-writable (mode {mode:o}); run `chmod 700 {}` \
                 or pass another --work-dir",
                base.display(),
                base.display()
            ));
        }
        check_acl(
            fd.as_fd(),
            &format!("the work dir {}", path.display()),
            path,
        )
    }

    /// Resolve `base` from `/` downward through held descriptors, creating
    /// missing directories mode 0700, and check every directory on the way
    /// (see the module docs). A symlink on the way is followed only when it
    /// is owned by root or the effective user, inside a directory that passed
    /// its checks, so nobody else can retarget it; any other symlink, and a
    /// symlink as the base itself, is refused.
    pub(crate) fn open_base(base: &Path, hooks: &mut Hooks<'_>) -> Result<Base, String> {
        let me = euid();
        let absolute = if base.is_absolute() {
            base.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|e| format!("cannot resolve {}: {e}", base.display()))?
                .join(base)
        };
        let mut pending: VecDeque<OsString> = names(&absolute);
        let root = open_root().map_err(|e| format!("cannot open /: {e}"))?;
        let root_path = PathBuf::from("/");
        if pending.is_empty() {
            check_base(base, &root_path, &root, me, hooks)?;
            return Ok(Base {
                path: root_path,
                fd: root,
            });
        }
        check_ancestor(base, &root_path, &root, me, hooks)?;
        (hooks.after_step)(&root_path);
        let mut stack: Vec<(PathBuf, OwnedFd)> = vec![(root_path, root)];
        let mut symlinks = 0;
        let mut created = 0;
        while let Some(name) = pending.pop_front() {
            if name == ".." {
                if stack.len() > 1 {
                    stack.pop();
                }
                continue;
            }
            let last = pending.is_empty();
            let (parent_path, parent) = stack.last().expect("the root stays on the stack");
            let path = parent_path.join(&name);
            match open_dir_at(parent.as_fd(), &name) {
                Ok(fd) => {
                    if !last {
                        check_ancestor(base, &path, &fd, me, hooks)?;
                    }
                    stack.push((path.clone(), fd));
                    (hooks.after_step)(&path);
                }
                Err(e) if e.raw_os_error() == Some(libc::ENOENT) => {
                    // One budget for every missing component of this base
                    // together, a creation lost to a race included; not a
                    // per-component retry count.
                    created += 1;
                    if created > 64 {
                        return Err(format!(
                            "{} keeps disappearing while it is being created",
                            path.display()
                        ));
                    }
                    match mkdir_at(parent.as_fd(), &name) {
                        Ok(()) => {}
                        // Someone created it meanwhile: the open decides.
                        Err(e) if e.raw_os_error() == Some(libc::EEXIST) => {}
                        Err(e) => return Err(format!("cannot create {}: {e}", path.display())),
                    }
                    pending.push_front(name);
                }
                Err(e)
                    if matches!(
                        e.raw_os_error(),
                        Some(libc::ELOOP | libc::ENOTDIR | libc::EMLINK)
                    ) =>
                {
                    let st = lstat_at(parent.as_fd(), &name)
                        .map_err(|e| format!("cannot inspect {}: {e}", path.display()))?;
                    if !is_type(&st, libc::S_IFLNK) {
                        return Err(format!("{} is not a directory", path.display()));
                    }
                    if last {
                        return Err(format!(
                            "the work dir {} is a symlink; pass a real directory",
                            base.display()
                        ));
                    }
                    let uid = (hooks.uid)(&path, Kind::Symlink, &observed(&st))?;
                    if uid != 0 && uid != me {
                        return Err(format!(
                            "the work dir {} goes through {}, a symlink owned by uid {uid} that \
                             its owner could repoint; pass the real path instead",
                            base.display(),
                            path.display()
                        ));
                    }
                    symlinks += 1;
                    if symlinks > MAX_SYMLINKS {
                        return Err(format!(
                            "the work dir {} goes through more than {MAX_SYMLINKS} symlinks",
                            base.display()
                        ));
                    }
                    let target = readlink_at(parent.as_fd(), &name)
                        .map_err(|e| format!("cannot read the symlink {}: {e}", path.display()))?;
                    if target.is_absolute() {
                        stack.truncate(1);
                    }
                    for component in names(&target).into_iter().rev() {
                        pending.push_front(component);
                    }
                    (hooks.after_step)(&path);
                }
                Err(e) => return Err(format!("cannot open {}: {e}", path.display())),
            }
        }
        let (path, fd) = stack.pop().expect("the root stays on the stack");
        check_base(base, &path, &fd, me, hooks)?;
        Ok(Base { path, fd })
    }

    /// The names in `path`, `..` kept (it is resolved against the real
    /// parent on the stack), `.` and the root dropped.
    fn names(path: &Path) -> VecDeque<OsString> {
        path.components()
            .filter_map(|c| match c {
                Component::Normal(name) => Some(name.to_os_string()),
                Component::ParentDir => Some(OsString::from("..")),
                _ => None,
            })
            .collect()
    }

    impl Base {
        /// Create a new, uniquely named run directory, mode 0700, with
        /// `mkdirat` under the held base descriptor, trying at most
        /// [`MAX_RUN_ATTEMPTS`] names.
        pub(crate) fn allocate(&self, hooks: &mut Hooks<'_>) -> Result<RunDir, String> {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%.6fZ");
            let mut attempts = 0;
            let name = loop {
                attempts += 1;
                if attempts > MAX_RUN_ATTEMPTS {
                    return Err(format!(
                        "cannot create a run directory under {}: {MAX_RUN_ATTEMPTS} fresh names \
                         were all taken",
                        self.path.display()
                    ));
                }
                let n = NEXT.fetch_add(1, Ordering::Relaxed);
                let name = OsString::from(format!("run-{stamp}-{}-{n}", std::process::id()));
                match mkdir_at(self.fd.as_fd(), &name) {
                    Ok(()) => break name,
                    Err(e) if e.raw_os_error() == Some(libc::EEXIST) => continue,
                    Err(e) => {
                        return Err(format!(
                            "cannot create {}: {e}",
                            self.path.join(&name).display()
                        ));
                    }
                }
            };
            let path = self.path.join(&name);
            let base_fd = self
                .fd
                .try_clone()
                .map_err(|e| format!("cannot hold {}: {e}", self.path.display()))?;
            let fd = match open_dir_at(self.fd.as_fd(), &name) {
                Ok(fd) => fd,
                Err(e) => {
                    let _ = remove_at(self.fd.as_fd(), &name);
                    return Err(format!("cannot open {}: {e}", path.display()));
                }
            };
            if let Err(e) = check_acl(
                fd.as_fd(),
                &format!("the work dir {}", path.display()),
                &path,
            ) {
                drop(fd);
                let _ = remove_at(self.fd.as_fd(), &name);
                return Err(e);
            }
            (hooks.after_step)(&path);
            Ok(RunDir {
                path,
                name,
                base_fd,
                fd,
            })
        }
    }

    impl RunDir {
        /// Confirm that [`RunDir::path`] leads to the directory this run holds,
        /// so the pathnames the callbacks get name the checked tree.
        pub(crate) fn verify_path(&self) -> Result<(), String> {
            use std::os::unix::fs::MetadataExt;
            let held = fstat(self.fd.as_fd())
                .map_err(|e| format!("cannot inspect {}: {e}", self.path.display()))?;
            let held = observed(&held);
            let named = std::fs::metadata(&self.path).map(|m| (m.dev(), m.ino()));
            if named.ok() != Some((held.dev, held.ino)) {
                return Err(format!(
                    "the work dir path {} changed while it was being set up; try again",
                    self.path.display()
                ));
            }
            Ok(())
        }

        /// Create `name` (mode 0700) inside the run directory, under its held
        /// descriptor, check its ACL, and return its path.
        pub(crate) fn make_private_child(&self, name: &str) -> Result<PathBuf, String> {
            let path = self.path.join(name);
            mkdir_at(self.fd.as_fd(), OsStr::new(name))
                .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
            let child = open_dir_at(self.fd.as_fd(), OsStr::new(name))
                .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
            check_acl(
                child.as_fd(),
                &format!("the work dir {}", path.display()),
                &path,
            )?;
            Ok(path)
        }

        /// Remove `name` and everything under it, through the held run
        /// directory descriptor, following no symlink.
        pub(crate) fn remove_child(&self, name: &str) -> io::Result<()> {
            remove_at(self.fd.as_fd(), OsStr::new(name))
        }

        /// Unlink the one file `dirs/.../file` inside the run directory: each
        /// of `dirs` is opened relative to the one before it, starting at the
        /// held run descriptor, with `O_NOFOLLOW`, and `file` is unlinked
        /// without being followed (a symlink there is removed, its target is
        /// not). Nothing else is removed: a directory at `file` is refused,
        /// and so is any name that is not a single plain component (empty,
        /// `.`, `..`, or holding a `/`), so every step stays below the held
        /// run directory.
        pub(crate) fn remove_file_in(&self, dirs: &[&str], file: &str) -> io::Result<()> {
            if dirs
                .iter()
                .chain([&file])
                .any(|n| n.is_empty() || *n == "." || *n == ".." || n.contains('/'))
            {
                return Err(io::Error::from(io::ErrorKind::InvalidInput));
            }
            let mut held: Option<OwnedFd> = None;
            for dir in dirs {
                let parent = held.as_ref().map_or(self.fd.as_fd(), |fd| fd.as_fd());
                held = Some(open_dir_at(parent, OsStr::new(dir))?);
            }
            let parent = held.as_ref().map_or(self.fd.as_fd(), |fd| fd.as_fd());
            unlink_at(parent, OsStr::new(file), 0)
        }

        /// Remove the whole run directory, relative to the held base
        /// descriptor, following no symlink. The directory at the run's name
        /// must be the one this run holds (same device and inode as the held
        /// run descriptor); when it is not, nothing there is removed and the
        /// error says so. The final `rmdir` of the name follows the
        /// comparison, so an empty directory swapped in between the two can
        /// still be removed.
        pub(crate) fn remove(&self) -> io::Result<()> {
            let named = open_dir_at(self.base_fd.as_fd(), &self.name)?;
            let found = observed(&fstat(named.as_fd())?);
            let held = observed(&fstat(self.fd.as_fd())?);
            if (found.dev, found.ino) != (held.dev, held.ino) {
                return Err(io::Error::other(
                    "the directory at that path is no longer this run's own (it was renamed or \
                     replaced), so nothing in it was removed, and this run's directory is left \
                     wherever it was moved",
                ));
            }
            remove_contents(named.as_fd(), 0)?;
            drop(named);
            unlink_at(self.base_fd.as_fd(), &self.name, libc::AT_REMOVEDIR)
        }
    }
}

#[cfg(not(unix))]
mod fallback {
    use super::{Base, Hooks, MAX_RUN_ATTEMPTS, RunDir};
    use std::ffi::OsString;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Path-based: create `base` when missing, refuse a symlink or a
    /// non-directory, and use its canonical path. No ownership or ancestor
    /// checks, and nothing is pinned.
    pub(crate) fn open_base(base: &Path, _hooks: &mut Hooks<'_>) -> Result<Base, String> {
        if base.symlink_metadata().is_err() {
            std::fs::create_dir_all(base)
                .map_err(|e| format!("cannot create {}: {e}", base.display()))?;
        }
        let meta = base
            .symlink_metadata()
            .map_err(|e| format!("cannot inspect {}: {e}", base.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "the work dir {} is a symlink; pass a real directory",
                base.display()
            ));
        }
        if !meta.is_dir() {
            return Err(format!(
                "the work dir {} is not a directory",
                base.display()
            ));
        }
        let path = base
            .canonicalize()
            .map_err(|e| format!("cannot resolve {}: {e}", base.display()))?;
        Ok(Base { path })
    }

    impl Base {
        pub(crate) fn allocate(&self, hooks: &mut Hooks<'_>) -> Result<RunDir, String> {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%.6fZ");
            for _ in 0..MAX_RUN_ATTEMPTS {
                let n = NEXT.fetch_add(1, Ordering::Relaxed);
                let name = OsString::from(format!("run-{stamp}-{}-{n}", std::process::id()));
                let path = self.path.join(&name);
                match std::fs::create_dir(&path) {
                    Ok(()) => {
                        (hooks.after_step)(&path);
                        return Ok(RunDir { path, name });
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(format!("cannot create {}: {e}", path.display())),
                }
            }
            Err(format!(
                "cannot create a run directory under {}: {MAX_RUN_ATTEMPTS} fresh names were all \
                 taken",
                self.path.display()
            ))
        }
    }

    impl RunDir {
        pub(crate) fn verify_path(&self) -> Result<(), String> {
            let _ = &self.name;
            Ok(())
        }

        pub(crate) fn make_private_child(&self, name: &str) -> Result<PathBuf, String> {
            let path = self.path.join(name);
            std::fs::create_dir(&path)
                .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
            Ok(path)
        }

        pub(crate) fn remove_child(&self, name: &str) -> io::Result<()> {
            std::fs::remove_dir_all(self.path.join(name))
        }

        pub(crate) fn remove_file_in(&self, dirs: &[&str], file: &str) -> io::Result<()> {
            let mut path = self.path.clone();
            path.extend(dirs);
            path.push(file);
            std::fs::remove_file(path)
        }

        pub(crate) fn remove(&self) -> io::Result<()> {
            std::fs::remove_dir_all(&self.path)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(read: &AclRead) -> String {
        judge_acl("the work dir /w", Path::new("/w"), read).unwrap_err()
    }

    /// Scenario: An object with no extended ACL, or with deny entries only (as macOS home folders carry), passes the ACL judgement.
    #[test]
    fn acl_without_allow_entries_is_accepted() {
        let path = Path::new("/w");
        assert_eq!(judge_acl("the work dir /w", path, &AclRead::Absent), Ok(()));
        assert_eq!(
            judge_acl("the work dir /w", path, &AclRead::Entries(vec![])),
            Ok(())
        );
        assert_eq!(
            judge_acl(
                "the work dir /w",
                path,
                &AclRead::Entries(vec![AclEntry::Deny, AclEntry::Deny])
            ),
            Ok(())
        );
    }

    /// Scenario: Any allow entry, alone or among deny entries, and an entry of an unknown kind are refused with the `chmod -N` remedy; an ACL that cannot be read is refused too.
    #[test]
    fn acl_with_an_allow_or_unknown_entry_or_unreadable_is_refused() {
        for entries in [
            vec![AclEntry::Allow],
            vec![AclEntry::Deny, AclEntry::Allow],
            vec![AclEntry::Other(7)],
        ] {
            let e = refused(&AclRead::Entries(entries.clone()));
            assert!(
                e.contains("the work dir /w has an access-control list that grants rights beyond its mode bits")
                    && e.contains("`chmod -N /w`")
                    && e.contains("--work-dir"),
                "{entries:?}: {e}"
            );
        }
        let e = refused(&AclRead::Unreadable("Permission denied".into()));
        assert!(
            e.contains("cannot read the access-control list of /w")
                && e.contains("Permission denied"),
            "{e}"
        );
    }

    #[cfg(unix)]
    fn nest(top: &Path, levels: usize) -> PathBuf {
        let mut deepest = top.to_path_buf();
        for _ in 0..levels {
            deepest.push("d");
        }
        std::fs::create_dir_all(&deepest).unwrap();
        deepest
    }

    #[cfg(unix)]
    fn remove_under(parent: &Path, name: &str) -> std::io::Result<()> {
        use std::os::fd::AsFd;
        let dir = std::fs::File::open(parent).unwrap();
        unix::remove_at(dir.as_fd(), std::ffi::OsStr::new(name))
    }

    /// Scenario: A tree whose deepest directory sits exactly `MAX_REMOVE_DEPTH` levels below the removed directory, with a file at the bottom, is removed completely.
    #[cfg(unix)]
    #[test]
    fn cleanup_removes_a_tree_at_the_depth_limit() {
        let tmp = crate::private_tempdir();
        let deepest = nest(&tmp.path().join("top"), MAX_REMOVE_DEPTH);
        std::fs::write(deepest.join("leaf"), "x").unwrap();
        remove_under(tmp.path(), "top").unwrap();
        assert!(!tmp.path().join("top").exists());
    }

    /// Scenario: A tree one directory deeper than `MAX_REMOVE_DEPTH` makes cleanup return an error instead of recursing further; the deepest directory and a sibling outside the tree both survive.
    #[cfg(unix)]
    #[test]
    fn cleanup_refuses_a_tree_past_the_depth_limit_and_touches_nothing_outside() {
        let tmp = crate::private_tempdir();
        let deepest = nest(&tmp.path().join("top"), MAX_REMOVE_DEPTH + 1);
        std::fs::write(tmp.path().join("sibling"), "must survive").unwrap();
        let e = remove_under(tmp.path(), "top").unwrap_err();
        assert!(e.to_string().contains("nested more than 256 levels"), "{e}");
        assert!(deepest.is_dir(), "the tree past the limit was entered");
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("sibling")).unwrap(),
            "must survive"
        );
    }

    /// Scenario: A directory holding more entries than one cleanup batch (files and subdirectories) is emptied and removed, so batching re-reads until nothing is left.
    #[cfg(unix)]
    #[test]
    fn cleanup_removes_a_directory_wider_than_one_batch() {
        let tmp = crate::private_tempdir();
        let top = tmp.path().join("top");
        std::fs::create_dir(&top).unwrap();
        for i in 0..REMOVE_BATCH * 2 + 3 {
            if i % 5 == 0 {
                std::fs::create_dir(top.join(format!("d{i}"))).unwrap();
                std::fs::write(top.join(format!("d{i}/f")), "x").unwrap();
            } else {
                std::fs::write(top.join(format!("f{i}")), "x").unwrap();
            }
        }
        remove_under(tmp.path(), "top").unwrap();
        assert!(!top.exists());
    }

    /// Create `path` and any missing parent, each mode 0700 whatever the
    /// umask, so the resolver's ancestor checks pass.
    #[cfg(unix)]
    fn private_dirs(path: &Path) {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
            .unwrap();
    }

    /// A chain of `links` symlinks, `l0` → `l1` → … → `real`, in `dir`.
    #[cfg(unix)]
    fn symlink_chain(dir: &Path, links: usize) {
        private_dirs(&dir.join("real"));
        for i in 0..links {
            let target = if i + 1 == links {
                "real".to_string()
            } else {
                format!("l{}", i + 1)
            };
            std::os::unix::fs::symlink(target, dir.join(format!("l{i}"))).unwrap();
        }
    }

    /// Scenario: A work base reached through a chain of exactly 40 symlinks the user owns resolves to the real directory at the chain's end.
    #[cfg(unix)]
    #[test]
    fn resolver_follows_a_chain_of_forty_symlinks() {
        let tmp = crate::private_tempdir();
        let root = tmp.path().canonicalize().unwrap();
        symlink_chain(&root, 40);
        let base = Hooks::production(|hooks| open_base(&root.join("l0/base"), hooks)).unwrap();
        assert_eq!(base.path, root.join("real/base"));
    }

    /// Scenario: A work base reached through a chain of 41 symlinks is refused for going through more than 40, and no base is created at the chain's end.
    #[cfg(unix)]
    #[test]
    fn resolver_refuses_a_chain_of_forty_one_symlinks() {
        let tmp = crate::private_tempdir();
        let root = tmp.path().canonicalize().unwrap();
        symlink_chain(&root, 41);
        let e = Hooks::production(|hooks| open_base(&root.join("l0/base"), hooks))
            .err()
            .unwrap();
        assert!(e.contains("more than 40 symlinks"), "{e}");
        assert!(!root.join("real/base").exists());
    }

    /// Scenario: A symlink whose relative target climbs with `..` (`a/link` → `../b/c`) is resolved against the directory that holds it, so the base lands in `b/c/base`.
    #[cfg(unix)]
    #[test]
    fn resolver_resolves_a_relative_symlink_target_with_dot_dot() {
        let tmp = crate::private_tempdir();
        let root = tmp.path().canonicalize().unwrap();
        private_dirs(&root.join("a"));
        private_dirs(&root.join("b/c"));
        std::os::unix::fs::symlink("../b/c", root.join("a/link")).unwrap();
        let base = Hooks::production(|hooks| open_base(&root.join("a/link/base"), hooks)).unwrap();
        assert_eq!(base.path, root.join("b/c/base"));
        assert!(root.join("b/c/base").is_dir());
    }
}
