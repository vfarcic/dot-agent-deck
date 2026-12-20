//! What a test on Windows needs to know of a folder or file that Unix answers
//! with a mode, an inode and a symbolic link (PRD #2828): who may do what with
//! it, which object it is, and a junction, which needs no privilege to make.

#![cfg(windows)]
#![allow(dead_code)] // Each test file uses a different subset.

use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::os::windows::io::AsRawHandle as _;
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACL, DACL_SECURITY_INFORMATION, GetAce, GetSecurityDescriptorControl,
    PSECURITY_DESCRIPTOR, PSID,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, GetFileInformationByHandle,
};

/// Everyone, whom `icacls` takes by SID whatever the system's language.
pub const EVERYONE: &str = "S-1-1-0";
/// The service account a test gives a folder away to.
pub const LOCAL_SERVICE: &str = "S-1-5-19";
/// Windows itself and the administrators, who are what root is on Unix.
const ROOT: [&str; 2] = ["S-1-5-18", "S-1-5-32-544"];

/// The right to add, replace or remove what is in a folder, or to take such a
/// right: write, append, delete a child, delete, change the permissions or the
/// owner, and the generic forms of those.
const WRITE: u32 = 0x2 | 0x4 | 0x40 | 0x1_0000 | 0x4_0000 | 0x8_0000 | 0x4000_0000 | 0x1000_0000;
const READ: u32 = 0x1 | 0x8000_0000 | 0x1000_0000;

/// One entry that lets somebody do something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub who: String,
    pub rights: u32,
    /// Only for what is created in the folder, not for the folder.
    pub for_children_only: bool,
}

/// Who may do what with a file or folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    /// It takes nothing from the folder it is in.
    pub protected: bool,
    pub grants: Vec<Grant>,
}

pub fn access(path: &Path) -> Access {
    const ACCESS_ALLOWED: u8 = 0;
    const INHERIT_ONLY: u8 = 0x8;
    const PROTECTED: u16 = 0x1000;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut acl: *mut ACL = std::ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: the name ends in a zero, and the two out-parameters are valid.
    let failed = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut acl,
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    assert_eq!(failed, ERROR_SUCCESS, "permissions of {}", path.display());
    assert!(!acl.is_null(), "{} is open to everybody", path.display());
    let (mut control, mut revision) = (0, 0);
    // SAFETY: the descriptor was just returned, and the out-parameters are
    // valid.
    assert_ne!(
        unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) },
        0
    );
    // SAFETY: the list was just returned and lives as long as the descriptor.
    let count = unsafe { (*acl).AceCount };
    let mut grants = Vec::new();
    for i in 0..u32::from(count) {
        let mut entry = std::ptr::null_mut();
        // SAFETY: an index below the count, and a valid out-parameter.
        assert_ne!(unsafe { GetAce(acl, i, &mut entry) }, 0);
        let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
        // SAFETY: every entry starts with the header, and one of this type is
        // an `ACCESS_ALLOWED_ACE`, whose SID starts at `SidStart`.
        unsafe {
            if (*entry).Header.AceType == ACCESS_ALLOWED {
                grants.push(Grant {
                    who: sid(std::ptr::addr_of!((*entry).SidStart).cast_mut().cast()),
                    rights: (*entry).Mask,
                    for_children_only: (*entry).Header.AceFlags & INHERIT_ONLY != 0,
                });
            }
        }
    }
    // SAFETY: the descriptor was allocated by the call above and is not used
    // after this.
    unsafe { LocalFree(descriptor.cast()) };
    Access {
        protected: control & PROTECTED != 0,
        grants,
    }
}

/// # Safety
/// `raw` points to a valid SID.
unsafe fn sid(raw: PSID) -> String {
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: a valid SID by this function's contract, and an out-parameter.
    assert_ne!(unsafe { ConvertSidToStringSidW(raw, &mut text) }, 0);
    let mut length = 0;
    // SAFETY: the string ends in a zero, up to which it is readable, and is
    // freed once, after it was copied.
    unsafe {
        while *text.add(length) != 0 {
            length += 1;
        }
        let copied = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
        LocalFree(text.cast());
        copied
    }
}

/// The SID of the user this test runs as.
pub fn own_sid() -> String {
    let output = Command::new(system_program("whoami.exe"))
        .args(["/user", "/fo", "csv", "/nh"])
        .output()
        .expect("run whoami");
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .rsplit(',')
        .next()
        .map(|last| last.trim_matches('"').to_string())
        .filter(|sid| sid.starts_with("S-1-"))
        .unwrap_or_else(|| panic!("whoami names no SID: {output:?}"))
}

/// Nobody but the user may do anything with `path`, and nothing it is in can
/// change that: Unix's modes 0600 and 0700.
pub fn assert_owner_only(path: &Path) {
    let (access, own) = (access(path), own_sid());
    assert!(
        access.protected
            && !access.grants.is_empty()
            && access.grants.iter().all(|grant| grant.who == own),
        "{} is not the user's ({own}) alone: {access:?}",
        path.display()
    );
}

fn others(path: &Path, rights: u32) -> Vec<Grant> {
    let own = own_sid();
    access(path)
        .grants
        .into_iter()
        .filter(|grant| !grant.for_children_only && grant.rights & rights != 0)
        .filter(|grant| grant.who != own && !ROOT.contains(&grant.who.as_str()))
        .collect()
}

/// Who else may write to `path`: Unix's group and other write bits.
pub fn other_writers(path: &Path) -> Vec<Grant> {
    others(path, WRITE)
}

/// Who else may read `path`.
pub fn other_readers(path: &Path) -> Vec<Grant> {
    others(path, READ)
}

/// Change the permissions of `path` with Windows' own tool.
pub fn icacls(path: &Path, args: &[&str]) {
    let output = Command::new(system_program("icacls.exe"))
        .arg(plain(path))
        .args(args)
        .output()
        .expect("run icacls");
    assert!(output.status.success(), "icacls {args:?}: {output:?}");
}

/// Let everybody change `path`, and all that is created in it if it is a
/// folder: what one under `C:\` gives every signed-in user by itself.
pub fn open_to_everyone(path: &Path) {
    let inherited = if path.is_dir() { "(OI)(CI)" } else { "" };
    icacls(path, &["/grant", &format!("*{EVERYONE}:{inherited}M")]);
    assert!(!other_writers(path).is_empty(), "the premise: others write");
}

/// Which file or folder `path` names: its volume and its number there. A link
/// is itself, not what it leads to.
pub fn identity(path: &Path) -> (u64, u64) {
    let file = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .unwrap_or_else(|e| panic!("open {}: {e}", path.display()));
    // SAFETY: plain old data for which zeroes are valid.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: an open handle and a valid out-parameter.
    let answered = unsafe { GetFileInformationByHandle(file.as_raw_handle() as HANDLE, &mut info) };
    assert_ne!(answered, 0, "{}", std::io::Error::last_os_error());
    (
        info.dwVolumeSerialNumber.into(),
        u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
    )
}

/// Make `link` a junction to the folder `target`. It goes with
/// [`std::fs::remove_dir`], which leaves the target alone.
pub fn junction(target: &Path, link: &Path) {
    let output = Command::new(system_program("cmd.exe"))
        .raw_arg(format!(
            "/d /s /c \"mklink /J \"{}\" \"{}\"\"",
            plain(link).display(),
            plain(target).display()
        ))
        .output()
        .expect("run mklink");
    assert!(output.status.success(), "mklink: {output:?}");
    assert!(is_link(link), "{} is no junction", link.display());
    assert_eq!(
        std::fs::canonicalize(link).expect("follow the junction"),
        std::fs::canonicalize(target).expect("the target"),
    );
}

/// Whether `path` itself leads elsewhere, as a junction and a symbolic link do.
pub fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|found| found.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

/// `path` without the `\\?\` that `canonicalize` puts before it, which
/// `cmd.exe` and the tools above do not take.
pub fn plain(path: &Path) -> PathBuf {
    let text = path.to_str().expect("UTF-8 path");
    PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(text))
}

fn system_program(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
        .join("System32")
        .join(name)
}
