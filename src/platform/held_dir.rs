//! A folder held open on Windows so that its path keeps naming it (PRD #2828).
//!
//! Windows starts a program in a folder by the folder's path, and has no way
//! to start it in a folder that is already open, as Linux has. Instead, an open
//! handle keeps the path true: while [`HeldDir`] lives, its folder cannot be
//! renamed or deleted, and neither can a folder above it. The project folder is
//! held from the check of a prepared start until the role's process is in it
//! ([`hold_until_entered`]).

use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStringExt as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::{AsHandle as _, AsRawHandle as _, BorrowedHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_ID_INFO, FILE_LIST_DIRECTORY, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW, READ_CONTROL, VOLUME_NAME_DOS,
};
use windows_sys::Win32::System::Threading::WaitForSingleObject;

/// A folder held open so that nobody can rename, delete or replace it, nor
/// rename a folder above it. What is in the folder can still be changed, by
/// other programs too.
///
/// It is shared for writing on purpose. Windows opens the folder a file is
/// renamed into for writing, so without that nobody could save a file in it
/// the way `git` and many editors do. The price is that the folder could be
/// turned into a junction where it stands. Windows does that to an empty folder
/// only, so whoever needs that excluded also holds something inside it.
#[derive(Debug, Clone)]
pub(crate) struct HeldDir {
    file: Arc<File>,
    /// Where the folder really is, with no link in it.
    path: PathBuf,
}

impl HeldDir {
    /// Hold the folder at `path`; refused when `path` itself is a link.
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        Self::open_with(path, FILE_FLAG_OPEN_REPARSE_POINT)
    }

    /// Hold the folder `path` leads to.
    pub(crate) fn open_following(path: &Path) -> io::Result<Self> {
        Self::open_with(path, 0)
    }

    fn open_with(path: &Path, flags: u32) -> io::Result<Self> {
        let file = std::fs::OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | READ_CONTROL)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            // Windows opens a folder only with backup semantics, which grant
            // nothing the caller does not have.
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | flags)
            .open(path)?;
        let kind = file.metadata()?.file_type();
        // A symbolic link or a junction. A OneDrive folder is a reparse point
        // too, but leads nowhere else.
        if kind.is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "it is a link to another folder",
            ));
        }
        if !kind.is_dir() {
            return Err(io::Error::from(io::ErrorKind::NotADirectory));
        }
        let path = final_path(&file)?;
        Ok(Self {
            file: Arc::new(file),
            path,
        })
    }

    pub(crate) fn file(&self) -> &File {
        &self.file
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

/// Where the object behind `file` is, spelled as [`std::fs::canonicalize`]
/// spells a path.
pub(crate) fn final_path(file: &File) -> io::Result<PathBuf> {
    let mut buf = vec![0_u16; 512];
    loop {
        // SAFETY: the handle is open for the call, and `buf` is ours and as
        // long as the length says.
        let len = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
            )
        } as usize;
        match len {
            0 => return Err(io::Error::last_os_error()),
            // The path's length; a buffer too small gets the size it needs.
            _ if len < buf.len() => {
                return Ok(std::ffi::OsString::from_wide(&buf[..len]).into());
            }
            _ => buf.resize(len + 1, 0),
        }
    }
}

/// What tells one file or folder from another that took its name: the volume
/// and the number it has there, which no other has while this one is open.
pub(crate) fn file_identity(file: &File) -> Option<(u64, u64)> {
    let mut info = FILE_ID_INFO::default();
    // SAFETY: the handle is open for the call, and `info` is a valid
    // out-pointer of the type and size the class fills.
    let answered = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            std::ptr::from_mut(&mut info).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    } != 0;
    if answered {
        return Some((
            info.VolumeSerialNumber,
            fold_file_id(info.FileId.Identifier),
        ));
    }
    // FAT has no such number, and neither has every file server.
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: as above, for this call's own type.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return None;
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Some((u64::from(info.dwVolumeSerialNumber), index))
}

/// A file's 128-bit number as 64 bits. On NTFS the upper half is empty and the
/// lower one is the number. ReFS, which a Dev Drive has, uses both, so there
/// it is a digest of the two.
fn fold_file_id(id: [u8; 16]) -> u64 {
    use sha2::Digest as _;
    let first = |bytes: &[u8]| {
        let mut half = [0; 8];
        half.copy_from_slice(&bytes[..8]);
        u64::from_le_bytes(half)
    };
    if id[8..] == [0; 8] {
        first(&id)
    } else {
        first(&sha2::Sha256::digest(id))
    }
}

/// How long a start waits for its process to open its working folder. It takes
/// milliseconds unless the machine is very busy.
const ENTER_WAIT: Duration = Duration::from_secs(2);
/// How long the folder is held at most for a process that has not.
const ENTER_LIMIT: Duration = Duration::from_secs(60);

/// Keep `held` until `process`, just started in the folder it holds, has opened
/// that as its working folder. A new process does that by path, after the call that started
/// it has returned. From then on the process' own handle keeps the folder where
/// it is. Past [`ENTER_WAIT`] the holding goes on in the background.
///
/// An error means that the folder is no longer held and the process is not
/// known to be in it, so the caller must end the process.
pub(crate) fn hold_until_entered(
    process: BorrowedHandle<'_>,
    held: impl Send + 'static,
) -> io::Result<()> {
    if wait_until_entered(process, ENTER_WAIT) {
        return Ok(());
    }
    hold_in_the_background(process.try_clone_to_owned(), held).inspect_err(|error| {
        tracing::warn!(%error, "could not go on holding a role's project folder");
    })
}

fn hold_in_the_background(
    process: io::Result<OwnedHandle>,
    held: impl Send + 'static,
) -> io::Result<()> {
    let process = process?;
    std::thread::Builder::new()
        .name("hold-project-dir".into())
        .spawn(move || {
            if !wait_until_entered(process.as_handle(), ENTER_LIMIT) {
                tracing::warn!("a role never opened its project folder; no longer holding it");
            }
            drop(held);
        })?;
    tracing::info!("a role has not opened its project folder yet; the folder stays held");
    Ok(())
}

fn wait_until_entered(process: BorrowedHandle<'_>, limit: Duration) -> bool {
    let until = Instant::now() + limit;
    loop {
        // SAFETY: a process handle that is open for the call.
        let ended = unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } == WAIT_OBJECT_0;
        if ended || working_folder_handle(process).is_some() {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The handle `process` has on its working folder, a number that means nothing
/// in this process, or `None` while it has none.
///
/// It is in the process' own memory, at places that have not moved in any
/// 64-bit Windows; were they to, the folder is held for longer than needed.
fn working_folder_handle(process: BorrowedHandle<'_>) -> Option<u64> {
    /// `RTL_USER_PROCESS_PARAMETERS::CurrentDirectory.Handle`.
    const FOLDER_HANDLE: u64 = 0x48;

    // The two lowest bits are free for marks, which Windows sets on a handle
    // that is the parent's and not yet the process' own.
    crate::platform::proc::Parameters::of(process)?
        .word(FOLDER_HANDLE)
        .filter(|handle| *handle != 0 && handle & 3 == 0)
}

/// The longest path Windows starts a program in, whatever the program or the
/// machine allow for other paths.
pub(crate) const LONGEST_WORKING_FOLDER: usize = 258;

/// `path` as a program can be started in it: without the `\\?\` that
/// canonical paths carry, in which `cmd.exe` does not start.
pub(crate) fn startable(path: &Path) -> PathBuf {
    path.to_str().map_or_else(
        || path.to_path_buf(),
        |text| PathBuf::from(super::paths::without_verbatim_prefix(text).as_ref()),
    )
}

#[cfg(test)]
#[path = "held_dir_tests.rs"]
mod tests;
