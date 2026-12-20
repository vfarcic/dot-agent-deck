//! PRD #2828: how the deck opens an agent's records on Windows, where a path
//! is all `std` opens one by.
//!
//! [`open_file`] and [`open_dir`] open what a path names and then ask Windows
//! where the opened object really is. A symbolic link or a junction anywhere
//! in the path, put there before or while it was opened, leads somewhere
//! else, so the answer differs from the path asked for and the object is
//! refused. That is the confinement `openat2`'s `RESOLVE_NO_SYMLINKS` gives on
//! Linux, checked after the open instead of during it: nothing has been read
//! from the object yet.

use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStringExt as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_NAME_NORMALIZED, GetFileInformationByHandle, GetFinalPathNameByHandleW, VOLUME_NAME_DOS,
};

/// The file at `path`, a path with no link in it, opened for reading; an
/// error when it is a link, or was reached through one.
pub(super) fn open_file(path: &Path) -> io::Result<File> {
    open(path, 0)
}

/// The folder at `path`, as [`open_file`] opens a file; an error also when it
/// is not a folder.
pub(super) fn open_dir(path: &Path) -> io::Result<File> {
    // Windows opens a folder only with backup semantics, which grant nothing
    // the caller does not have.
    let dir = open(path, FILE_FLAG_BACKUP_SEMANTICS)?;
    if dir.metadata()?.is_dir() {
        Ok(dir)
    } else {
        Err(io::Error::from(io::ErrorKind::NotADirectory))
    }
}

fn open(path: &Path, flags: u32) -> io::Result<File> {
    let file = open_itself(path, flags)?;
    let there = final_path(&file)?;
    // Windows answers in the case the names are stored in.
    if there.to_string_lossy().to_lowercase() == path.to_string_lossy().to_lowercase() {
        Ok(file)
    } else {
        Err(refused("reached through a link"))
    }
}

/// `path` opened for reading, refused when it is itself a link; a link in a
/// folder above it is followed.
pub(super) fn open_itself(path: &Path, flags: u32) -> io::Result<File> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | flags)
        .open(path)?;
    if file.metadata()?.file_type().is_symlink() {
        Err(refused("a link"))
    } else {
        Ok(file)
    }
}

fn refused(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, why)
}

/// Where the object behind `file` is, spelled as [`std::fs::canonicalize`]
/// spells a path.
fn final_path(file: &File) -> io::Result<PathBuf> {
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

/// Whether the object behind `file` belongs to this user or to the computer's
/// administrators. A file an elevated agent wrote belongs to the
/// Administrators group, whose members can change any file here anyway.
pub(super) fn owned_by_this_user(file: &File) -> bool {
    crate::platform::fsperm::verify_owner_is_user_or_administrators(file.as_raw_handle()).is_ok()
}

/// What tells one file from another that took its name: the volume's serial
/// number and the file's index on it.
pub(super) fn identity(file: &File) -> Option<(u64, u64)> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is open for the call, and `info` is a valid
    // out-pointer of the type it fills.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return None;
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Some((u64::from(info.dwVolumeSerialNumber), index))
}
