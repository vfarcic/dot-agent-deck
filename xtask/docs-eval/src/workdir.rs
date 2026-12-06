//! The eval's work base and run directories (issue #2664).
//!
//! On Unix the base is resolved from `/` downward, one component at a time,
//! each opened with `openat(parent, name, O_DIRECTORY | O_NOFOLLOW)` relative
//! to the descriptor of its already-checked parent and checked with `fstat`
//! on the descriptor just opened. A check therefore describes the directory
//! that is then used: renaming or replacing a path component after it was
//! opened does not change what the held descriptors refer to. The run
//! directory and its `site/` and `home/` are created with `mkdirat` under
//! those descriptors, and cleanup removes them through the descriptors too,
//! with a remover that never follows a symlink (`fstatat(AT_SYMLINK_NOFOLLOW)`,
//! `openat(O_NOFOLLOW)`, `unlinkat`). These are POSIX `*at` calls that Linux
//! and macOS both provide, so macOS takes the same code (its tests have run on
//! Linux only so far); `/proc/self/fd` is not used.
//!
//! The callbacks (seeding the credential, writing the site, the agent's HOME
//! and working directory) are handed ordinary pathnames, because a spawned
//! CLI needs one. Those pathnames are the resolved path of the checked chain,
//! and [`RunDir::verify_path`] confirms before the credential is copied that
//! the pathname leads to the run directory the descriptors hold. After that,
//! every directory on the path is one only root or the effective user can
//! rename entries in (or a sticky one whose relevant entry is theirs), so
//! another local user cannot redirect the pathname. Root, the same user and a
//! change of mount namespace can still change the tree while the eval runs;
//! the cleanup, which goes through the descriptors, stays inside the run's own
//! directory even then (a bind mount inside it, which needs root, aside).
//!
//! Other platforms keep a path-based fallback with none of these checks.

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

#[cfg(unix)]
mod unix {
    use super::{Base, Hooks, Kind, Observed, RunDir};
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

    /// The names in the directory `fd` refers to, `.` and `..` left out.
    fn entries(fd: BorrowedFd<'_>) -> io::Result<Vec<OsString>> {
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
        let mut names = Vec::new();
        loop {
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
    /// its parent's descriptor.
    pub(super) fn remove_at(dir: BorrowedFd<'_>, name: &OsStr) -> io::Result<()> {
        let st = lstat_at(dir, name)?;
        if !is_type(&st, libc::S_IFDIR) {
            return unlink_at(dir, name, 0);
        }
        let child = open_dir_at(dir, name)?;
        for entry in entries(child.as_fd())? {
            remove_at(child.as_fd(), &entry)?;
        }
        drop(child);
        unlink_at(dir, name, libc::AT_REMOVEDIR)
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
        Ok(())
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
        Ok(())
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
        /// `mkdirat` under the held base descriptor.
        pub(crate) fn allocate(&self, hooks: &mut Hooks<'_>) -> Result<RunDir, String> {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%.6fZ");
            let name = loop {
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
        /// descriptor, and return its path.
        pub(crate) fn make_private_child(&self, name: &str) -> Result<PathBuf, String> {
            let path = self.path.join(name);
            mkdir_at(self.fd.as_fd(), OsStr::new(name))
                .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
            Ok(path)
        }

        /// Remove `name` and everything under it, through the held run
        /// directory descriptor, following no symlink.
        pub(crate) fn remove_child(&self, name: &str) -> io::Result<()> {
            remove_at(self.fd.as_fd(), OsStr::new(name))
        }

        /// Remove the whole run directory, through the held base descriptor,
        /// following no symlink.
        pub(crate) fn remove(&self) -> io::Result<()> {
            remove_at(self.base_fd.as_fd(), &self.name)
        }
    }
}

#[cfg(not(unix))]
mod fallback {
    use super::{Base, Hooks, RunDir};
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
            loop {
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

        pub(crate) fn remove(&self) -> io::Result<()> {
            std::fs::remove_dir_all(&self.path)
        }
    }
}
